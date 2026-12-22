//! 角色抽取、LLM 单句批标注与 100% 原文零改动保真校验。

use novelvoice_domain::{
    AgeGroup, AnnotationSettings, Chapter, Character, Gender, Segment, SegmentType, StoryboardShot,
    UsageLog, ValidationState,
};
use novelvoice_infra::ResourceCatalog;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::control::TaskControlGate;
use crate::llm_client::{ChatMessage, LlmCallMeta, LlmClient, LlmError};
use crate::storyboard::{VisualTriggerItem, build_shots_from_visual_triggers};

fn bracket_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\[([^\]\n]{1,60})\]").unwrap())
}

fn scoped_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"</?([a-zA-Z_][a-zA-Z0-9_-]*)>").unwrap())
}

fn whitespace_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

fn density_hint(density: &str) -> &'static str {
    match density {
        "low" => "低（仅在极端情绪或关键转折时加标签，旁白几乎不加）",
        "high" => "高（台词与关键旁白均精细刻画语气、停顿与重音，但仍不超过每句上限）",
        _ => "中（旁白保持平稳讲述，台词按情境适度标注情绪或简短中文指令）",
    }
}

const ROLE_PALETTE: &[&str] = &[
    "#1967D2", "#188038", "#D93025", "#E37400", "#8430CE",
    "#007B83", "#C2185B", "#3949AB", "#558B2F", "#6D4C41",
];

fn pick_color(name: &str) -> String {
    let sum: usize = name.chars().map(|ch| ch as usize).sum();
    ROLE_PALETTE[sum % ROLE_PALETTE.len()].to_string()
}

fn is_allowed_bracket_tag(inner: &str, catalog: &ResourceCatalog) -> bool {
    catalog.pauses_ref().contains(inner)
        || catalog.emotions_ref().contains(inner)
        || catalog.tones_ref().contains(inner)
        || catalog.sfx_ref().contains(inner)
}

pub fn strip_allowed_inline_tags(text: &str, catalog: &ResourceCatalog) -> String {
    let allowed_scoped = catalog.scoped_tags_ref();

    let s = bracket_tag_re()
        .replace_all(text, |caps: &regex::Captures<'_>| {
            let inner = caps[1].trim().to_ascii_lowercase();
            if is_allowed_bracket_tag(&inner, catalog) {
                String::new()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned();

    scoped_tag_re()
        .replace_all(&s, |caps: &regex::Captures<'_>| {
            let tag = caps[1].trim().to_ascii_lowercase();
            if allowed_scoped.contains(&tag) {
                String::new()
            } else {
                caps[0].to_string()
            }
        })
        .into_owned()
}

pub fn sanitize_inline_tags(
    text: &str,
    catalog: &ResourceCatalog,
    max_tags: usize,
) -> (String, bool) {
    let allowed_scoped = catalog.scoped_tags_ref();

    let mut repaired = false;
    let mut tag_count = 0usize;

    let mut s = String::with_capacity(text.len());
    let mut last = 0usize;
    for caps in bracket_tag_re().captures_iter(text) {
        let m = caps.get(0).unwrap();
        s.push_str(&text[last..m.start()]);
        let inner = caps[1].trim().to_ascii_lowercase();
        if !is_allowed_bracket_tag(&inner, catalog) || tag_count >= max_tags {
            repaired = true;
        } else {
            tag_count += 1;
            s.push('[');
            s.push_str(&inner);
            s.push(']');
        }
        last = m.end();
    }
    s.push_str(&text[last..]);

    let tokens: Vec<(usize, usize, String, bool)> = scoped_tag_re()
        .captures_iter(&s)
        .map(|caps| {
            let m = caps.get(0).unwrap();
            let tag = caps[1].trim().to_ascii_lowercase();
            let is_close = m.as_str().starts_with("</");
            (m.start(), m.end(), tag, is_close)
        })
        .collect();

    if !tokens.is_empty() {
        let mut keep_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut open_stack: Vec<(usize, usize, String)> = Vec::new();
        for &(start, end, ref tag, is_close) in &tokens {
            if !allowed_scoped.contains(tag) {
                repaired = true;
                continue;
            }
            if !is_close {
                open_stack.push((start, end, tag.clone()));
            } else {
                let matched_idx = open_stack.iter().rposition(|(_, _, t)| t == tag);
                if let Some(idx) = matched_idx {
                    if tag_count < max_tags {
                        let (o_start, o_end, _) = open_stack.remove(idx);
                        keep_spans.insert((o_start, o_end));
                        keep_spans.insert((start, end));
                        tag_count += 1;
                    } else {
                        repaired = true;
                    }
                } else {
                    repaired = true;
                }
            }
        }
        if !open_stack.is_empty() {
            repaired = true;
        }

        let mut out = String::with_capacity(s.len());
        let mut cursor = 0usize;
        for &(start, end, _, _) in &tokens {
            out.push_str(&s[cursor..start]);
            if keep_spans.contains(&(start, end)) {
                out.push_str(&s[start..end].to_ascii_lowercase());
            } else {
                repaired = true;
            }
            cursor = end;
        }
        out.push_str(&s[cursor..]);
        s = out;
    }

    (s, repaired)
}

/// 100% 原文零改动保真校验。
pub fn validate_verbatim(
    raw_text: &str,
    annotated_text: &str,
    catalog: &ResourceCatalog,
    max_tags: usize,
) -> (String, ValidationState, String) {
    if annotated_text.trim().is_empty() {
        return (
            raw_text.to_string(),
            ValidationState::Repaired,
            "annotated 为空，回填原文".to_string(),
        );
    }
    let (cleaned, repaired) = sanitize_inline_tags(annotated_text, catalog, max_tags);
    let plain = strip_allowed_inline_tags(&cleaned, catalog);

    let norm_raw = whitespace_re().replace_all(raw_text, "");
    let norm_plain = whitespace_re().replace_all(&plain, "");
    if norm_raw == norm_plain {
        let state = if repaired {
            ValidationState::Repaired
        } else {
            ValidationState::Ok
        };
        return (cleaned, state, String::new());
    }

    let raw_prev: String = raw_text.chars().take(40).collect();
    let plain_prev: String = plain.chars().take(40).collect();
    (
        raw_text.to_string(),
        ValidationState::Error,
        format!("原文不一致：期望「{raw_prev}」，实际剥离标签后为「{plain_prev}」"),
    )
}

pub fn normalize_vocal_intensity(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "scream" | "screaming" | "shout" | "shouting" | "yell" | "yelling" | "roar" => {
            "scream".to_string()
        }
        "groan" | "groaning" | "moan" | "moaning" | "pant" | "panting" | "sob" | "sobbing"
        | "whimper" | "whimpering" | "wail" | "wailing" | "pain" => "groan".to_string(),
        "whisper" | "whispering" | "murmur" => "whisper".to_string(),
        _ => String::new(),
    }
}

/// 校验并净化叫喊/呻吟类片段的专用 TTS 演绎脚本：
/// - 仅在 `vocal_intensity` 为 `"scream"` 或 `"groan"` 时允许生效，普通叙述/常规对白严格返回空字符串；
/// - 放宽方括号内非语言/自然语言表演标签数量（最多 6 处），但严控额外文字长度防止 LLM 编造无关台词。
pub fn sanitize_vocal_tts_script(
    raw_text: &str,
    seg_type: SegmentType,
    tts_script: &str,
    vocal_intensity: &str,
    catalog: &ResourceCatalog,
) -> String {
    if !matches!(vocal_intensity, "scream" | "groan") {
        return String::new();
    }
    let trimmed = tts_script.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let raw_chars = raw_text.chars().count();
    // 防止误改长篇纯叙述旁白
    if seg_type == SegmentType::Narration && raw_chars > 24 {
        let has_vocal_cue = raw_text.contains('！')
            || raw_text.contains('!')
            || raw_text.contains('…')
            || raw_text.contains('—')
            || raw_text.contains('啊')
            || raw_text.contains('呃')
            || raw_text.contains('唔')
            || raw_text.contains('呜');
        if !has_vocal_cue {
            return String::new();
        }
    }

    let mut allowed_brackets = catalog.pauses();
    allowed_brackets.extend(catalog.emotions());
    allowed_brackets.extend(catalog.tones());
    allowed_brackets.extend(catalog.sfx());

    let compact = trimmed.replace(['\r', '\n'], " ");
    let mut out = String::with_capacity(compact.len());
    let mut last = 0usize;
    let mut tag_count = 0usize;
    const MAX_VOCAL_TAGS: usize = 6;

    for caps in bracket_tag_re().captures_iter(&compact) {
        let m = caps.get(0).unwrap();
        out.push_str(&compact[last..m.start()]);
        let inner_raw = caps[1].trim();
        let inner_lower = inner_raw.to_ascii_lowercase();
        let is_whitelisted = allowed_brackets.contains(&inner_lower);
        // 同时允许 Fish S2/S3 简短自然语言发声指令（<= 32 字符，不含尖括号/引号）
        let is_short_cue = !inner_raw.is_empty()
            && inner_raw.chars().count() <= 32
            && !inner_raw.contains('<')
            && !inner_raw.contains('>')
            && !inner_raw.contains('"');
        if tag_count < MAX_VOCAL_TAGS && (is_whitelisted || is_short_cue) {
            tag_count += 1;
            out.push('[');
            if is_whitelisted {
                out.push_str(&inner_lower);
            } else {
                out.push_str(inner_raw);
            }
            out.push(']');
        }
        last = m.end();
    }
    out.push_str(&compact[last..]);

    let cleaned = whitespace_re().replace_all(out.trim(), " ").into_owned();
    let plain = bracket_tag_re().replace_all(&cleaned, "").into_owned();
    let plain_chars = plain.trim().chars().count();
    let max_plain_chars = (raw_chars.saturating_mul(4) + 28).clamp(28, 140);
    if plain_chars == 0 || plain_chars > max_plain_chars {
        return String::new();
    }

    // 如果剥离标签后与原文完全一致且未添加任何内联标签，无需单独存 tts_script
    let norm_raw = whitespace_re().replace_all(raw_text, "");
    let norm_cleaned = whitespace_re().replace_all(&cleaned, "");
    if norm_raw == norm_cleaned {
        return String::new();
    }

    cleaned
}

fn parse_gender(val: &str) -> Gender {
    match val.trim().to_ascii_lowercase().as_str() {
        "male" | "男" => Gender::Male,
        "female" | "女" => Gender::Female,
        _ => Gender::Unknown,
    }
}

fn parse_age_group(val: &str) -> AgeGroup {
    match val.trim().to_ascii_lowercase().as_str() {
        "child" | "儿童" => AgeGroup::Child,
        "teen" | "少年" => AgeGroup::Teen,
        "middle" | "中年" => AgeGroup::Middle,
        "elder" | "老年" => AgeGroup::Elder,
        _ => AgeGroup::Young,
    }
}

fn extract_paragraph_key(segment_id: &str) -> Option<&str> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"-(p\d+)-").unwrap());
    re.captures(segment_id)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

fn parse_pause_ms_value(item: &Value) -> Option<i32> {
    let v = item.get("pause_after_ms")?;
    let raw = if let Some(i) = v.as_i64() {
        i
    } else if let Some(f) = v.as_f64() {
        f.round() as i64
    } else {
        let s = v.as_str()?;
        s.trim().parse::<i64>().ok()?
    };
    if raw < 0 {
        return None;
    }
    Some((raw as i32).clamp(0, 2500))
}

/// 将单批次 LLM 返回的 pause_after_ms 应用到目标片段：
/// - 只要该批次中模型为至少一个片段给出了 > 0 的停顿值，即认定模型已启用动态节奏控制，
///   直接信任模型输出的停顿（包含刻意给出的 0ms 紧促衔接与较短停顿），不再被固定下限强制拉高；
/// - 若模型在整批中完全遗漏或全部填 0，则安全回退到预切分器的启发式默认停顿。
pub(crate) fn apply_model_pause_ms(
    target: &mut Segment,
    item: &Value,
    batch_has_explicit_pauses: bool,
) {
    if let Some(ms) = parse_pause_ms_value(item)
        && (ms > 0 || batch_has_explicit_pauses) {
            target.pause_after_ms = ms;
        }
}

fn format_role_bible_for_text(characters: &[Character], chapter_text: &str) -> String {
    let mut sorted = characters.to_vec();
    // 长篇小说角色表超过 25 个时按章裁剪：保留特殊角色、主/配角，以及姓名/别名在本章出现的次要角色
    if sorted.len() > 25 && !chapter_text.is_empty() {
        sorted.retain(|c| {
            c.is_special
                || c.importance != "minor"
                || (!c.name.is_empty() && chapter_text.contains(&c.name))
                || c.aliases
                    .iter()
                    .any(|a| !a.is_empty() && chapter_text.contains(a.as_str()))
        });
    }
    sorted.sort_by(|a, b| (!a.is_special, &a.id).cmp(&(!b.is_special, &b.id)));
    let rows: Vec<Value> = sorted
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "name": c.name,
                "aliases": c.aliases,
                "gender": c.gender.as_str(),
                "age_group": c.age_group.as_str(),
                "speech_style": c.speech_style,
            })
        })
        .collect();
    serde_json::to_string(&rows).unwrap_or_else(|_| "[]".to_string())
}

fn resolve_speaker_id(
    raw_speaker: &str,
    characters: &[Character],
    default_type: SegmentType,
) -> (String, Option<String>) {
    let mut label = raw_speaker.trim();
    if let Some(stripped) = label.strip_prefix("NEW:") {
        label = stripped.trim();
    }
    if label.is_empty() {
        let fb = if default_type == SegmentType::Narration {
            "narrator"
        } else {
            "unknown"
        };
        return (fb.to_string(), None);
    }

    let lower = label.to_ascii_lowercase();
    for ch in characters {
        if ch.id.eq_ignore_ascii_case(&lower)
            || ch.name == label
            || ch.aliases.iter().any(|a| a == label)
        {
            return (ch.id.clone(), None);
        }
    }

    match label {
        "旁白" | "叙述" | "叙述者" | "narrator" => ("narrator".to_string(), None),
        "系统" | "系统提示" | "system" => ("system".to_string(), None),
        "群众" | "众人" | "crowd" => ("crowd".to_string(), None),
        _ => (String::new(), Some(label.to_string())),
    }
}

/// 单块 LLM 批注进度回调：`(chunks_done, chunks_total, delta_prompt_tokens, delta_cached_tokens, delta_completion_tokens)`。
pub type ChunkProgressHook = Arc<dyn Fn(usize, usize, i64, i64, i64) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct AnnotationResult {
    pub segments: Vec<Segment>,
    pub new_characters: Vec<Character>,
    pub visual_shots: Vec<StoryboardShot>,
    pub summary: String,
    pub usage_logs: Vec<UsageLog>,
    pub cancelled: bool,
}

pub struct NovelAnnotator {
    catalog: ResourceCatalog,
    settings: AnnotationSettings,
}

impl NovelAnnotator {
    pub fn new(catalog: ResourceCatalog, settings: AnnotationSettings) -> Self {
        Self { catalog, settings }
    }

    pub async fn extract_characters(
        &self,
        chapters: &[Chapter],
        existing_characters: &[Character],
        llm_client: &LlmClient,
        max_chars_input: usize,
        control_gate: Option<Arc<TaskControlGate>>,
    ) -> Result<(Vec<Character>, Vec<UsageLog>), LlmError> {
        if let Some(gate) = &control_gate
            && !gate.wait_if_paused("").await {
                return Err(LlmError::new("任务已中止", None, false));
            }
        let mut excerpt_parts = Vec::new();
        let mut used = 0usize;
        for ch in chapters {
            let body = if ch.clean_text.is_empty() {
                &ch.raw_text
            } else {
                &ch.clean_text
            };
            let remain = max_chars_input.saturating_sub(used);
            if remain == 0 {
                break;
            }
            let slice: String = body.chars().take(remain).collect();
            let took = slice.chars().count();
            excerpt_parts.push(format!("【{}】\n{slice}", ch.title));
            used += took;
        }
        if excerpt_parts.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }

        let system_prompt = self
            .catalog
            .load_prompt("role_extract")
            .map_err(|e| LlmError::new(format!("加载角色抽取提示词失败：{e}"), None, false))?;
        let user_prompt = format!(
            "【已有角色表】\n{}\n\n【小说正文节选】\n{}",
            format_role_bible_for_text(existing_characters, ""),
            excerpt_parts.join("\n\n")
        );

        let messages = vec![
            ChatMessage {
                role: "system".to_string(),
                content: system_prompt,
            },
            ChatMessage {
                role: "user".to_string(),
                content: user_prompt,
            },
        ];

        let _inflight = control_gate
            .as_ref()
            .map(|g| g.track_llm_inflight(""));
        let (data, resp) = if let Some(gate) = &control_gate {
            tokio::select! {
                _ = gate.wait_cancelled("") => {
                    return Err(LlmError::new("任务已中止", None, false));
                }
                res = llm_client.chat_json(
                    &messages,
                    None,
                    LlmCallMeta {
                        step_label: format!("角色圣经抽取（{} 章节选）", excerpt_parts.len()),
                        stage: "role_extract".to_string(),
                        ..Default::default()
                    },
                ) => res?
            }
        } else {
            llm_client
                .chat_json(
                    &messages,
                    None,
                    LlmCallMeta {
                        step_label: format!("角色圣经抽取（{} 章节选）", excerpt_parts.len()),
                        stage: "role_extract".to_string(),
                        ..Default::default()
                    },
                )
                .await?
        };
        drop(_inflight);

        let usage = UsageLog {
            provider: "llm".to_string(),
            model: resp.model,
            chapter_id: chapters.first().map(|c| c.id.clone()).unwrap_or_default(),
            input_units: resp.prompt_tokens,
            cached_units: resp.cached_tokens,
            output_units: resp.completion_tokens,
            ..Default::default()
        };

        let mut existing_names: HashSet<String> = existing_characters
            .iter()
            .flat_map(|c| std::iter::once(c.name.clone()).chain(c.aliases.clone()))
            .collect();

        let mut new_chars = Vec::new();
        if let Some(items) = data.get("characters").and_then(Value::as_array) {
            for item in items {
                let Some(name) = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if existing_names.contains(name) {
                    continue;
                }
                let aliases: Vec<String> = item
                    .get("aliases")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|a| !a.is_empty() && *a != name)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();
                let imp_raw = item
                    .get("importance")
                    .and_then(Value::as_str)
                    .unwrap_or("minor")
                    .trim()
                    .to_ascii_lowercase();
                let importance = match imp_raw.as_str() {
                    "main" | "supporting" | "minor" => imp_raw,
                    _ => "minor".to_string(),
                };
                let ch = Character {
                    id: format!("char_{}", &Uuid::new_v4().simple().to_string()[..8]),
                    name: name.to_string(),
                    aliases,
                    gender: parse_gender(item.get("gender").and_then(Value::as_str).unwrap_or("")),
                    age_group: parse_age_group(
                        item.get("age_group").and_then(Value::as_str).unwrap_or(""),
                    ),
                    personality: item
                        .get("personality")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(40)
                        .collect(),
                    speech_style: item
                        .get("speech_style")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(40)
                        .collect(),
                    appearance_prompt: item
                        .get("appearance_prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .chars()
                        .take(120)
                        .collect(),
                    importance,
                    is_special: false,
                    is_confirmed: true,
                    color_hex: pick_color(name),
                    ..Default::default()
                };
                existing_names.insert(name.to_string());
                new_chars.push(ch);
            }
        }

        Ok((new_chars, vec![usage]))
    }

    /// 为已有但缺少 `appearance_prompt` 的角色批量补全外貌与服饰设定（用于旧项目无痛升级）。
    pub async fn extract_missing_appearances(
        &self,
        chapters: &[Chapter],
        missing_chars: &[Character],
        llm_client: &LlmClient,
        max_chars_input: usize,
        control_gate: Option<Arc<TaskControlGate>>,
    ) -> Result<(HashMap<String, String>, Vec<UsageLog>), LlmError> {
        if missing_chars.is_empty() {
            return Ok((HashMap::new(), Vec::new()));
        }
        let mut excerpt_parts = Vec::new();
        let mut used = 0usize;
        for ch in chapters {
            let body = if ch.clean_text.is_empty() {
                &ch.raw_text
            } else {
                &ch.clean_text
            };
            let remain = max_chars_input.saturating_sub(used);
            if remain == 0 {
                break;
            }
            let slice: String = body.chars().take(remain).collect();
            let took = slice.chars().count();
            excerpt_parts.push(format!("【{}】\n{slice}", ch.title));
            used += took;
        }
        let role_list: Vec<Value> = missing_chars
            .iter()
            .map(|c| {
                json!({
                    "id": c.id,
                    "name": c.name,
                    "gender": c.gender.as_str(),
                    "age_group": c.age_group.as_str(),
                    "personality": c.personality,
                })
            })
            .collect();
        let messages = vec![
            ChatMessage {
                role: "system".to_string(),
                content: "你是专业的动漫角色设定师。请根据小说节选与角色基础资料，为每个缺少外貌设定的角色补全简明、具体、便于生成全身素体体态参考图与后续多镜头保持一致的永久外貌与身材体态设定（身高比例、骨架与体型胖瘦、肤色、脸型五官、瞳色、发型发色与核心气质，<=70字）。若原文未明写外貌，请结合小说时代背景与角色身份性格合理设计固定形象。只输出严格 JSON：{\"appearances\":[{\"id\":\"角色id\",\"appearance_prompt\":\"外貌与体态设定\"}]}".to_string(),
            },
            ChatMessage {
                role: "user".to_string(),
                content: format!(
                    "【待补全角色】\n{}\n\n【小说节选】\n{}",
                    serde_json::to_string(&role_list).unwrap_or_else(|_| "[]".into()),
                    excerpt_parts.join("\n\n")
                ),
            },
        ];
        if let Some(gate) = &control_gate
            && !gate.wait_if_paused("").await {
                return Err(LlmError::new("任务已中止", None, false));
            }
        let _inflight = control_gate.as_ref().map(|g| g.track_llm_inflight(""));
        let call_fut = llm_client.chat_json(
            &messages,
            None,
            LlmCallMeta {
                step_label: format!("补全 {} 个角色外貌设定", missing_chars.len()),
                stage: "role_appearance".to_string(),
                ..Default::default()
            },
        );
        let (data, resp) = if let Some(gate) = &control_gate {
            tokio::select! {
                _ = gate.wait_cancelled("") => {
                    return Err(LlmError::new("任务已中止", None, false));
                }
                r = call_fut => r?,
            }
        } else {
            call_fut.await?
        };
        drop(_inflight);

        let mut map = HashMap::new();
        if let Some(arr) = data.get("appearances").and_then(Value::as_array) {
            for item in arr {
                let id = item.get("id").and_then(Value::as_str).unwrap_or("").trim();
                let desc = item
                    .get("appearance_prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !id.is_empty() && !desc.is_empty() {
                    map.insert(id.to_string(), desc.chars().take(120).collect());
                }
            }
        }
        let usage = UsageLog {
            provider: "llm".to_string(),
            model: resp.model,
            chapter_id: chapters.first().map(|c| c.id.clone()).unwrap_or_default(),
            input_units: resp.prompt_tokens,
            cached_units: resp.cached_tokens,
            output_units: resp.completion_tokens,
            ..Default::default()
        };
        Ok((map, vec![usage]))
    }

    pub fn batch_segments_with_spans(
        &self,
        segments: &[Segment],
    ) -> Vec<(Vec<Segment>, Vec<Segment>, Vec<Segment>)> {
        let speakable: Vec<Segment> = segments
            .iter()
            .filter(|s| !matches!(s.seg_type, SegmentType::SceneBreak | SegmentType::Title))
            .cloned()
            .collect();
        if speakable.is_empty() {
            return Vec::new();
        }

        let limit = self.settings.batch_char_limit.max(600);
        let mut spans = Vec::new();
        let mut start = 0usize;
        let mut cur_chars = 0usize;
        for (idx, seg) in speakable.iter().enumerate() {
            let slen = seg.raw_text.chars().count();
            if idx > start && cur_chars + slen > limit {
                spans.push((start, idx));
                start = idx;
                cur_chars = 0;
            }
            cur_chars += slen;
        }
        spans.push((start, speakable.len()));

        let take_before = |pos: usize| -> Vec<Segment> {
            let mut picked = Vec::new();
            let mut total = 0usize;
            let lo = pos.saturating_sub(8);
            for i in (lo..pos).rev() {
                let s = &speakable[i];
                let sl = s.raw_text.chars().count();
                if !picked.is_empty() && total + sl > 650 {
                    break;
                }
                picked.push(s.clone());
                total += sl;
            }
            picked.reverse();
            picked
        };

        let take_after = |pos: usize| -> Vec<Segment> {
            let mut picked = Vec::new();
            let mut total = 0usize;
            let hi = (pos + 5).min(speakable.len());
            for s in &speakable[pos..hi] {
                let sl = s.raw_text.chars().count();
                if !picked.is_empty() && total + sl > 400 {
                    break;
                }
                picked.push(s.clone());
                total += sl;
            }
            picked
        };

        spans
            .into_iter()
            .map(|(s, e)| (speakable[s..e].to_vec(), take_before(s), take_after(e)))
            .collect()
    }

    fn build_annotate_system_prompt(
        &self,
        enable_on_demand_visual: bool,
    ) -> Result<String, LlmError> {
        let template = self
            .catalog
            .load_prompt("segment_annotate")
            .map_err(|e| LlmError::new(format!("加载标注提示词失败：{e}"), None, false))?;
        let mut emotions: Vec<_> = self.catalog.emotions().into_iter().collect();
        emotions.sort();
        let mut sfx: Vec<_> = self.catalog.sfx().into_iter().collect();
        sfx.sort();
        let mut tones: Vec<_> = self.catalog.tones().into_iter().collect();
        tones.sort();
        let mut scoped: Vec<_> = self.catalog.scoped_tags().into_iter().collect();
        scoped.sort();
        let scoped_str = scoped
            .into_iter()
            .map(|t| format!("<{t}>...</{t}>"))
            .collect::<Vec<_>>()
            .join(", ");
        let mut moods: Vec<_> = self.catalog.bgm_moods().into_iter().collect();
        moods.sort();

        let (visual_schema, visual_rules) = if enable_on_demand_visual {
            (
                r#"
  "visual_triggers": [
    {
      "segment_id": "触发新画面的起始片段id",
      "scene_change": true,
      "location": "场景地点（<=20字）",
      "time_weather": "时间/天气/光照（<=20字）",
      "shot_type": "景别与机位（如：全景、中景、特写）",
      "characters": ["出场角色标准名（最多3个；无人物空镜填[]）"],
      "visual_prompt": "60~140字中文画面描写（含环境光影、人物当下具体服饰穿搭、动作神态与氛围，不含文字水印）"
    }
  ],"#,
                r#"

9. 【按需画面触发 visual_triggers（宁少勿滥，由你自主判断是否有必要出图）】
   - 仅当本批文本中出现以下情况时才向 `visual_triggers` 添加条目：
     a) 较大的环境/地点/时间天气切换（换场景、进入新空间、日夜变化、回忆切入）；
     b) 重要角色首次亮相、显著换装或关键状态变化；
     c) 极具视觉张力的名场面、关键动作或高潮氛围转折；
     d) 若本批是本章第 1 块（第 1/N 块），建议在开篇首句产出 1 张开场环境建立图。
   - 若本批全程延续同一场景且只是平稳对话/心理铺垫，**严禁硬凑，直接输出 `"visual_triggers": []`**。
   - `scene_change`：换了新场景填 `true`，在同一场景内补关键特写/动作填 `false`。
   - `visual_prompt` 必须明确描写人物此刻剧情中的**具体服装穿着**与动作神态（因为角色固定参考图仅用于锁定相貌与身材体态），严禁出现字幕、对话气泡或文字水印要求。"#,
            )
        } else {
            ("", "")
        };

        Ok(template
            .replace("{DENSITY_HINT}", density_hint(&self.settings.density))
            .replace("{EMOTIONS}", &emotions.join(", "))
            .replace("{SFX}", &sfx.join(", "))
            .replace("{TONES}", &tones.join(", "))
            .replace("{SCOPED_TAGS}", &scoped_str)
            .replace("{BGM_MOODS}", &moods.join(", "))
            .replace("{VISUAL_ANNOTATION_JSON_SCHEMA}", visual_schema)
            .replace("{VISUAL_ANNOTATION_RULES}", visual_rules))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn annotate_chapter(
        &self,
        chapter: &Chapter,
        segments: &[Segment],
        characters: &[Character],
        llm_client: Arc<LlmClient>,
        prev_summary: &str,
        prev_chapter_tail: &str,
        auto_confirm_new_roles: bool,
        enable_on_demand_visual: bool,
        llm_semaphore: Arc<Semaphore>,
        control_gate: Option<Arc<TaskControlGate>>,
        on_chunk_progress: Option<ChunkProgressHook>,
    ) -> Result<AnnotationResult, LlmError> {
        let batch_specs = self.batch_segments_with_spans(segments);
        let total_batches = batch_specs.len();
        if let Some(cb) = &on_chunk_progress {
            cb(0, total_batches, 0, 0, 0);
        }
        if total_batches == 0 {
            return Ok(AnnotationResult {
                segments: segments.to_vec(),
                new_characters: Vec::new(),
                visual_shots: Vec::new(),
                summary: String::new(),
                usage_logs: Vec::new(),
                cancelled: false,
            });
        }

        let system_prompt = Arc::new(self.build_annotate_system_prompt(enable_on_demand_visual)?);
        let chapter_body = if chapter.clean_text.is_empty() {
            &chapter.raw_text
        } else {
            &chapter.clean_text
        };
        let role_bible = Arc::new(format_role_bible_for_text(characters, chapter_body));
        let mut prev_lines = Vec::new();
        if !prev_summary.trim().is_empty() {
            prev_lines.push(format!("前章剧情摘要：{}", prev_summary.trim()));
        }
        if !prev_chapter_tail.trim().is_empty() {
            let tail: String = prev_chapter_tail
                .trim()
                .chars()
                .rev()
                .take(480)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            prev_lines.push(format!("上一章结尾节选：\n{tail}"));
        }
        let prev_context = Arc::new(if prev_lines.is_empty() {
            "（本章为开篇或无前章信息）".to_string()
        } else {
            prev_lines.join("\n")
        });

        // 预先标记哪些片段位于自然段末尾，供 LLM 结合段落结构决定自然停顿节奏
        let mut para_end_ids: HashSet<String> = HashSet::new();
        for (i, seg) in segments.iter().enumerate() {
            if matches!(seg.seg_type, SegmentType::SceneBreak | SegmentType::Title) {
                continue;
            }
            let cur_pk = extract_paragraph_key(&seg.id);
            let next_pk = segments
                .get(i + 1)
                .and_then(|n| extract_paragraph_key(&n.id));
            if cur_pk.is_none() || cur_pk != next_pk {
                para_end_ids.insert(seg.id.clone());
            }
        }
        let para_end_ids = Arc::new(para_end_ids);

        let completed_chunks = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::with_capacity(total_batches);
        for (idx0, (batch, before_ctx, after_ctx)) in batch_specs.iter().cloned().enumerate() {
            let b_idx = idx0 + 1;
            let client = Arc::clone(&llm_client);
            let sem = Arc::clone(&llm_semaphore);
            let sys_p = Arc::clone(&system_prompt);
            let rb = Arc::clone(&role_bible);
            let prev_ctx = Arc::clone(&prev_context);
            let para_ends = Arc::clone(&para_end_ids);
            let gate_opt = control_gate.clone();
            let progress_cb = on_chunk_progress.clone();
            let done_counter = Arc::clone(&completed_chunks);
            let catalog = self.catalog.clone();
            let max_tags = self.settings.max_tags_per_segment;
            let ch_id = chapter.id.clone();
            let ch_idx = chapter.chapter_index;
            let ch_title = chapter.title.clone();

            handles.push(tokio::spawn(async move {
                let mut batch_results: HashMap<String, (Value, String, ValidationState, HashMap<String, Value>)> =
                    HashMap::new();
                let mut batch_visual_triggers: Vec<VisualTriggerItem> = Vec::new();
                let mut batch_usage = Vec::new();
                let mut batch_summary = String::new();
                let mut pending = batch;
                let mut error_feedback = String::new();
                let mut was_cancelled = false;

                let before_payload: Vec<Value> = before_ctx
                    .iter()
                    .map(|s| json!({"type": s.seg_type.as_str(), "text": s.raw_text}))
                    .collect();
                let after_payload: Vec<Value> = after_ctx
                    .iter()
                    .map(|s| json!({"type": s.seg_type.as_str(), "text": s.raw_text}))
                    .collect();

                for attempt in 0..3u32 {
                    if pending.is_empty() {
                        break;
                    }
                    // 每次发起请求前均经过门控：暂停态立刻挂起，中止态立刻退出
                    let permit = loop {
                        if let Some(gate) = &gate_opt
                            && !gate.wait_if_paused(&ch_id).await {
                                was_cancelled = true;
                                break None;
                            }
                        let acquired = if let Some(gate) = &gate_opt {
                            tokio::select! {
                                _ = gate.wait_cancelled(&ch_id) => {
                                    was_cancelled = true;
                                    None
                                }
                                p = sem.acquire() => Some(p.expect("semaphore closed"))
                            }
                        } else {
                            Some(sem.acquire().await.expect("semaphore closed"))
                        };
                        let Some(p) = acquired else {
                            break None;
                        };
                        if let Some(gate) = &gate_opt {
                            if gate.is_cancelled(&ch_id) {
                                drop(p);
                                was_cancelled = true;
                                break None;
                            }
                            if gate.is_paused(&ch_id) {
                                drop(p);
                                continue;
                            }
                        }
                        break Some(p);
                    };
                    let Some(_permit) = permit else {
                        break;
                    };

                    let input_payload: Vec<Value> = pending
                        .iter()
                        .map(|s| {
                            json!({
                                "id": s.id,
                                "type": s.seg_type.as_str(),
                                "para_end": para_ends.contains(&s.id),
                                "text": s.raw_text
                            })
                        })
                        .collect();

                    // 静态前缀（角色表 + 前情摘要）放在最前，动态块位置放在后面，最大化 DeepSeek/OpenAI/Gemini 前缀 KV-Cache 命中
                    let mut user_parts = vec![
                        format!("【角色表】\n{rb}"),
                        format!("【前情摘要】\n{prev_ctx}"),
                        format!("【章节位置】\n章节：《{ch_title}》 · 第 {b_idx}/{total_batches} 块"),
                    ];
                    if !before_payload.is_empty() {
                        user_parts.push(format!(
                            "【上文语境（仅供理解说话人与剧情，请勿输出到 segments）】\n{}",
                            serde_json::to_string(&before_payload).unwrap_or_default()
                        ));
                    }
                    if !after_payload.is_empty() {
                        user_parts.push(format!(
                            "【下文语境（仅供判断对白归属与情绪转折，请勿输出到 segments）】\n{}",
                            serde_json::to_string(&after_payload).unwrap_or_default()
                        ));
                    }
                    if !error_feedback.is_empty() {
                        user_parts.push(format!("【上次输出校验失败，请严格修正】\n{error_feedback}"));
                    }
                    user_parts.push(format!(
                        "【待标注片段】\n{}",
                        serde_json::to_string(&input_payload).unwrap_or_default()
                    ));

                    let messages = vec![
                        ChatMessage {
                            role: "system".to_string(),
                            content: (*sys_p).clone(),
                        },
                        ChatMessage {
                            role: "user".to_string(),
                            content: user_parts.join("\n\n"),
                        },
                    ];

                    let step_suffix = if attempt > 0 {
                        format!("（校验重试 {}/3）", attempt + 1)
                    } else {
                        String::new()
                    };
                    let meta = LlmCallMeta {
                        step_label: format!("{ch_idx:03} {ch_title} · 块 {b_idx}/{total_batches}{step_suffix}"),
                        stage: "annotate".to_string(),
                        chapter_id: ch_id.clone(),
                        chunk_index: b_idx,
                        chunk_total: total_batches,
                    };

                    let _inflight = gate_opt
                        .as_ref()
                        .map(|g| g.track_llm_inflight(&ch_id));
                    let call_res = if let Some(gate) = &gate_opt {
                        tokio::select! {
                            _ = gate.wait_cancelled(&ch_id) => {
                                was_cancelled = true;
                                drop(_inflight);
                                drop(_permit);
                                break;
                            }
                            res = client.chat_json(&messages, None, meta) => res
                        }
                    } else {
                        client.chat_json(&messages, None, meta).await
                    };
                    drop(_inflight);
                    drop(_permit);

                    let (data, resp) = match call_res {
                        Ok(pair) => pair,
                        Err(e) => {
                            if matches!(e.status_code, Some(401 | 402)) {
                                return Err(e);
                            }
                            error_feedback = format!("上次响应格式错误：{e}。请只输出合法 JSON。");
                            if attempt == 2 {
                                let done_now = done_counter.fetch_add(1, Ordering::SeqCst) + 1;
                                if let Some(cb) = &progress_cb {
                                    cb(done_now, total_batches, 0, 0, 0);
                                }
                            }
                            continue;
                        }
                    };

                    let p_tok = resp.prompt_tokens;
                    let c_tok = resp.cached_tokens;
                    let out_tok = resp.completion_tokens;
                    batch_usage.push(UsageLog {
                        provider: "llm".to_string(),
                        model: resp.model,
                        chapter_id: ch_id.clone(),
                        input_units: p_tok,
                        cached_units: c_tok,
                        output_units: out_tok,
                        ..Default::default()
                    });

                    let mut new_char_meta = HashMap::new();
                    if let Some(arr) = data.get("new_characters").and_then(Value::as_array) {
                        for nc in arr {
                            if let Some(name) = nc.get("name").and_then(Value::as_str).map(str::trim)
                                && !name.is_empty() {
                                    new_char_meta.insert(name.to_string(), nc.clone());
                                }
                        }
                    }

                    if attempt == 0
                        && let Some(sum) = data.get("summary").and_then(Value::as_str)
                            && !sum.trim().is_empty() {
                                batch_summary = sum.trim().to_string();
                            }

                    if enable_on_demand_visual
                        && let Some(arr) = data.get("visual_triggers").and_then(Value::as_array) {
                            for vt in arr {
                                let seg_id = vt
                                    .get("segment_id")
                                    .or_else(|| vt.get("id"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim();
                                let prompt = vt
                                    .get("visual_prompt")
                                    .or_else(|| vt.get("prompt"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .trim();
                                if seg_id.is_empty() || prompt.is_empty() {
                                    continue;
                                }
                                if batch_visual_triggers
                                    .iter()
                                    .any(|existing| existing.segment_id == seg_id)
                                {
                                    continue;
                                }
                                let chars_vec = vt
                                    .get("characters")
                                    .or_else(|| vt.get("character_ids"))
                                    .and_then(Value::as_array)
                                    .map(|a| {
                                        a.iter()
                                            .filter_map(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(String::from)
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                batch_visual_triggers.push(VisualTriggerItem {
                                    segment_id: seg_id.to_string(),
                                    scene_change: vt
                                        .get("scene_change")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(true),
                                    location: vt
                                        .get("location")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .trim()
                                        .to_string(),
                                    time_weather: vt
                                        .get("time_weather")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .trim()
                                        .to_string(),
                                    shot_type: vt
                                        .get("shot_type")
                                        .and_then(Value::as_str)
                                        .unwrap_or("中景")
                                        .trim()
                                        .to_string(),
                                    characters: chars_vec,
                                    visual_prompt: prompt.to_string(),
                                });
                            }
                        }

                    let mut returned_by_id = HashMap::new();
                    if let Some(arr) = data.get("segments").and_then(Value::as_array) {
                        for item in arr {
                            if let Some(id) = item.get("id").and_then(Value::as_str).map(str::trim)
                                && !id.is_empty() {
                                    returned_by_id.insert(id.to_string(), item.clone());
                                }
                        }
                    }

                    let mut retry_segs = Vec::new();
                    let mut retry_reasons = Vec::new();
                    for seg in pending {
                        let Some(item) = returned_by_id.get(&seg.id) else {
                            retry_reasons.push(format!("遗漏片段 id={}", seg.id));
                            retry_segs.push(seg);
                            continue;
                        };
                        let annot_raw = item
                            .get("annotated")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or(&seg.raw_text);
                        let (cleaned, state, reason) =
                            validate_verbatim(&seg.raw_text, annot_raw, &catalog, max_tags);
                        if state == ValidationState::Error {
                            retry_reasons.push(format!("片段 {} {reason}", seg.id));
                            retry_segs.push(seg);
                            continue;
                        }
                        batch_results.insert(
                            seg.id.clone(),
                            (item.clone(), cleaned, state, new_char_meta.clone()),
                        );
                    }
                    pending = retry_segs;
                    error_feedback = retry_reasons.into_iter().take(10).collect::<Vec<_>>().join("\n");

                    // 若本块全部完成或已是最后一次尝试，递增完成块计数并上报 Token 增量；否则只上报本轮 Token 增量
                    let finished_this_chunk = pending.is_empty() || attempt == 2;
                    let done_now = if finished_this_chunk {
                        done_counter.fetch_add(1, Ordering::SeqCst) + 1
                    } else {
                        done_counter.load(Ordering::SeqCst)
                    };
                    if let Some(cb) = &progress_cb {
                        cb(done_now, total_batches, p_tok, c_tok, out_tok);
                    }
                }

                Ok((
                    b_idx,
                    batch_results,
                    batch_visual_triggers,
                    batch_usage,
                    batch_summary,
                    was_cancelled,
                ))
            }));
        }

        let mut outputs = Vec::with_capacity(handles.len());
        let mut any_cancelled = false;
        let mut handle_iter = handles.into_iter();
        while let Some(handle) = handle_iter.next() {
            let res = match handle
                .await
                .map_err(|e| LlmError::new(format!("并发标注任务异常：{e}"), None, false))
            {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    for rest in handle_iter {
                        rest.abort();
                    }
                    return Err(e);
                }
                Err(e) => {
                    for rest in handle_iter {
                        rest.abort();
                    }
                    return Err(e);
                }
            };
            if res.5 {
                any_cancelled = true;
            }
            outputs.push(res);
        }
        if control_gate
            .as_ref()
            .is_some_and(|g| g.is_cancelled(&chapter.id))
        {
            any_cancelled = true;
        }
        outputs.sort_by_key(|o| o.0);

        let mut seg_map: HashMap<String, Segment> =
            segments.iter().cloned().map(|s| (s.id.clone(), s)).collect();
        let mut working_chars = characters.to_vec();
        let mut new_characters = Vec::new();
        let mut all_visual_triggers: Vec<VisualTriggerItem> = Vec::new();
        let mut usage_logs = Vec::new();
        let mut summary_parts = Vec::new();

        let valid_emotions = self.catalog.emotions();
        let valid_sfx = self.catalog.sfx();
        let valid_moods = self.catalog.bgm_moods();

        for ((_, result_map, b_triggers, b_usage, b_sum, _), (batch, _, _)) in
            outputs.into_iter().zip(batch_specs)
        {
            all_visual_triggers.extend(b_triggers);
            usage_logs.extend(b_usage);
            if !b_sum.is_empty() {
                summary_parts.push(b_sum);
            }
            let batch_has_explicit_pauses = result_map
                .values()
                .any(|(item, _, _, _)| parse_pause_ms_value(item).is_some_and(|ms| ms > 0));
            for seg in batch {
                let Some(target) = seg_map.get_mut(&seg.id) else {
                    continue;
                };
                let Some((item, cleaned_annotated, state, new_char_meta)) = result_map.get(&seg.id)
                else {
                    target.annotated_text = target.raw_text.clone();
                    target.validation_state = ValidationState::Fallback;
                    target.confidence = target.confidence.min(0.4);
                    continue;
                };

                let raw_speaker = item.get("speaker").and_then(Value::as_str).unwrap_or("");
                let (mut speaker_id, new_name) =
                    resolve_speaker_id(raw_speaker, &working_chars, target.seg_type);
                if speaker_id.is_empty()
                    && let Some(name) = new_name {
                        let meta = new_char_meta.get(&name);
                        let new_char = Character {
                            id: format!("char_{}", &Uuid::new_v4().simple().to_string()[..8]),
                            name: name.clone(),
                            aliases: meta
                                .and_then(|m| m.get("aliases"))
                                .and_then(Value::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(String::from)
                                        .collect()
                                })
                                .unwrap_or_default(),
                            gender: parse_gender(
                                meta.and_then(|m| m.get("gender"))
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            age_group: parse_age_group(
                                meta.and_then(|m| m.get("age_group"))
                                    .and_then(Value::as_str)
                                    .unwrap_or(""),
                            ),
                            personality: meta
                                .and_then(|m| m.get("personality"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .chars()
                                .take(40)
                                .collect(),
                            speech_style: meta
                                .and_then(|m| m.get("speech_style"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .chars()
                                .take(40)
                                .collect(),
                            appearance_prompt: meta
                                .and_then(|m| m.get("appearance_prompt"))
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .chars()
                                .take(120)
                                .collect(),
                            importance: "minor".to_string(),
                            is_special: false,
                            is_confirmed: auto_confirm_new_roles,
                            color_hex: pick_color(&name),
                            ..Default::default()
                        };
                        speaker_id = new_char.id.clone();
                        working_chars.push(new_char.clone());
                        new_characters.push(new_char);
                    }

                target.speaker_id = if speaker_id.is_empty() {
                    if target.seg_type == SegmentType::Narration {
                        "narrator".to_string()
                    } else {
                        "unknown".to_string()
                    }
                } else {
                    speaker_id
                };
                target.annotated_text = cleaned_annotated.clone();
                target.validation_state = *state;

                let em = item
                    .get("emotion")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                target.emotion = if valid_emotions.contains(&em) {
                    em
                } else {
                    String::new()
                };

                target.direction = item
                    .get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace(['[', ']'], "")
                    .trim()
                    .chars()
                    .take(30)
                    .collect();

                let sfx = item
                    .get("sfx_before")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                target.sfx_before = if valid_sfx.contains(&sfx) {
                    sfx
                } else {
                    String::new()
                };

                let raw_intensity = item
                    .get("vocal_intensity")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                target.vocal_intensity = normalize_vocal_intensity(raw_intensity);

                let raw_tts_script = item
                    .get("tts_script")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                target.tts_script = sanitize_vocal_tts_script(
                    &target.raw_text,
                    target.seg_type,
                    raw_tts_script,
                    &target.vocal_intensity,
                    &self.catalog,
                );

                let mood = item
                    .get("bgm_mood")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                target.bgm_mood = if valid_moods.contains(&mood) {
                    mood
                } else {
                    String::new()
                };

                target.confidence = item
                    .get("confidence")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.9)
                    .clamp(0.0, 1.0);

                apply_model_pause_ms(target, item, batch_has_explicit_pauses);
            }
        }

        let ordered_segments: Vec<Segment> = segments
            .iter()
            .filter_map(|s| seg_map.remove(&s.id))
            .collect();
        let chapter_summary: String = summary_parts.join(" ").chars().take(160).collect();
        let visual_shots = if enable_on_demand_visual {
            build_shots_from_visual_triggers(
                &chapter.id,
                &ordered_segments,
                &all_visual_triggers,
                &working_chars,
            )
        } else {
            Vec::new()
        };

        Ok(AnnotationResult {
            segments: ordered_segments,
            new_characters,
            visual_shots,
            summary: chapter_summary,
            usage_logs,
            cancelled: any_cancelled,
        })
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
    fn validates_verbatim_and_rejects_mutated_text() {
        let cat = load_catalog();
        let (cleaned, st, _) = validate_verbatim(
            "你别过来！",
            "[angry] <emphasis>你别过来！</emphasis>",
            &cat,
            3,
        );
        assert_eq!(st, ValidationState::Ok);
        assert!(cleaned.contains("[angry]"));

        // 篡改原文必须被识别为 Error
        let (_, st2, reason) = validate_verbatim("你别过来！", "[angry] 你不要过来！", &cat, 3);
        assert_eq!(st2, ValidationState::Error);
        assert!(reason.contains("原文不一致"));

        // 非白名单标签自动剥离并标记 Repaired
        let (cleaned3, st3, _) =
            validate_verbatim("轻声说道", "[unknown_tag] 轻声说道", &cat, 3);
        assert_eq!(st3, ValidationState::Repaired);
        assert_eq!(cleaned3.trim(), "轻声说道");
    }

    #[test]
    fn model_pause_ms_is_respected_without_fixed_floor_override() {
        let mut seg = Segment {
            pause_after_ms: 600,
            ..Default::default()
        };
        // 模型主动决定较短紧促停顿 140ms，不应被 600ms 段落默认值强制拉高
        apply_model_pause_ms(&mut seg, &json!({"pause_after_ms": 140}), true);
        assert_eq!(seg.pause_after_ms, 140);

        // 批次有动态停顿时，单句刻意给 0ms 抢话也应保留 0ms
        apply_model_pause_ms(&mut seg, &json!({"pause_after_ms": 0}), true);
        assert_eq!(seg.pause_after_ms, 0);

        // 若弱模型整批全部填 0（未启用动态停顿），保留预切分默认停顿作为安全兜底
        let mut fallback_seg = Segment {
            pause_after_ms: 350,
            ..Default::default()
        };
        apply_model_pause_ms(&mut fallback_seg, &json!({"pause_after_ms": 0}), false);
        assert_eq!(fallback_seg.pause_after_ms, 350);
    }

    #[test]
    fn vocal_tts_script_allows_expressive_cues_and_guards_normal_lines() {
        let cat = load_catalog();
        assert_eq!(normalize_vocal_intensity("screaming"), "scream");
        assert_eq!(normalize_vocal_intensity("groaning"), "groan");
        assert_eq!(normalize_vocal_intensity("whisper"), "whisper");
        assert_eq!(normalize_vocal_intensity("normal"), "");

        // 叫喊片段允许句中穿插非语言发声标签与拖音标点
        let script = sanitize_vocal_tts_script(
            "“啊啊啊啊！”",
            SegmentType::Dialogue,
            "[screaming] 啊——！[gasping] 呃啊——！",
            "scream",
            &cat,
        );
        assert_eq!(script, "[screaming] 啊——！[gasping] 呃啊——！");

        // 普通片段（vocal_intensity 为空）严禁通过 tts_script 改写原文
        let blocked = sanitize_vocal_tts_script(
            "他缓缓推开房门。",
            SegmentType::Narration,
            "[calm] 他慢慢地推开了房门。",
            "",
            &cat,
        );
        assert!(blocked.is_empty());

        // 防止 LLM 借 tts_script 编造超长无关台词
        let too_long = sanitize_vocal_tts_script(
            "啊！",
            SegmentType::Dialogue,
            "啊！这是一段模型自己胡乱编造出来的非常长非常长非常长非常长非常长的新增台词内容。",
            "scream",
            &cat,
        );
        assert!(too_long.is_empty());
    }
}

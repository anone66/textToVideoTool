//! 上下文分镜导演（LLM 分块滚动场景规划）、三种出图粒度控制与角色定妆照提示词组装。

use novelvoice_domain::{
    Book, Chapter, ChapterTimeline, Character, Segment, SegmentType, ShotGranularity, ShotStatus,
    StoryboardShot, TimelineEntry, UsageLog,
};
use novelvoice_infra::ResourceCatalog;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::control::{ConcurrencyLimiter, TaskControlGate};
use crate::llm_client::{ChatMessage, LlmCallMeta, LlmClient, LlmError};
use crate::renderer::extract_paragraph_key;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RollingSceneState {
    pub scene_id: String,
    pub location: String,
    pub time_weather: String,
    pub last_shot_summary: String,
}

#[derive(Debug, Clone)]
pub struct StoryboardPlanResult {
    pub shots: Vec<StoryboardShot>,
    pub usage_logs: Vec<UsageLog>,
    pub cancelled: bool,
}

pub type StoryboardChunkHook = Arc<dyn Fn(usize, usize, i64, i64) + Send + Sync>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VisualTriggerItem {
    pub segment_id: String,
    pub scene_change: bool,
    pub location: String,
    pub time_weather: String,
    pub shot_type: String,
    pub characters: Vec<String>,
    pub visual_prompt: String,
}

/// 根据项目全局画风与角色资料构造固定角色参考图提示词（支持全身素体体态参考图 / 标准着装定妆照）。
pub fn build_character_sheet_prompt(
    catalog: &ResourceCatalog,
    book: &Book,
    character: &Character,
) -> (String, String) {
    let style = catalog.resolve_visual_style_prompt(&book.visual_style_preset, &book.visual_style_prompt);
    let is_costumed = book.character_sheet_mode.trim().eq_ignore_ascii_case("costumed");
    let template = if is_costumed {
        catalog.load_prompt("character_sheet").unwrap_or_else(|_| {
            "请生成标准正面单人角色定妆照。画风：{VISUAL_STYLE}；角色：{NAME}（{GENDER}/{AGE_GROUP}）；性格：{PERSONALITY}；外貌：{APPEARANCE}。纯色浅灰背景，无文字水印。{NEGATIVE_CLAUSE}".to_string()
        })
    } else {
        catalog
            .load_prompt("character_sheet_body_base")
            .unwrap_or_else(|_| {
                "请生成单人正面全身素体体态参考图。画风：{VISUAL_STYLE}；角色：{NAME}（{GENDER}/{AGE_GROUP}）；性格：{PERSONALITY}；体型相貌：{APPEARANCE}。仅穿极简纯色无花纹贴身基础打底服以清晰呈现身高比例、身材胖瘦体态与五官相貌，纯色浅灰棚拍背景，无文字水印。{NEGATIVE_CLAUSE}".to_string()
            })
    };
    let gender_zh = match character.gender {
        novelvoice_domain::Gender::Male => "男性",
        novelvoice_domain::Gender::Female => "女性",
        novelvoice_domain::Gender::Unknown => "中性/未知",
    };
    let age_zh = match character.age_group {
        novelvoice_domain::AgeGroup::Child => "幼童",
        novelvoice_domain::AgeGroup::Teen => "少年/少女",
        novelvoice_domain::AgeGroup::Young => "青年",
        novelvoice_domain::AgeGroup::Middle => "中年",
        novelvoice_domain::AgeGroup::Elder => "老年",
    };
    let appearance = if character.appearance_prompt.trim().is_empty() {
        if is_costumed {
            format!(
                "符合「{}」身份气质的{}{}形象，五官清晰辨识度高，穿着整洁合体",
                character.name, age_zh, gender_zh
            )
        } else {
            format!(
                "符合「{}」身份气质的{}{}身形体态，比例匀称清晰，面部五官精致辨识度高",
                character.name, age_zh, gender_zh
            )
        }
    } else {
        character.appearance_prompt.trim().to_string()
    };
    let neg_clause = if book.visual_negative_prompt.trim().is_empty() {
        String::new()
    } else {
        format!(
            "{}. 避免出现：{}",
            if is_costumed { 5 } else { 6 },
            book.visual_negative_prompt.trim()
        )
    };
    let prompt = template
        .replace("{VISUAL_STYLE}", &style)
        .replace("{NAME}", &character.name)
        .replace("{GENDER}", gender_zh)
        .replace("{AGE_GROUP}", age_zh)
        .replace(
            "{PERSONALITY}",
            if character.personality.trim().is_empty() {
                "沉稳自然"
            } else {
                character.personality.trim()
            },
        )
        .replace("{APPEARANCE}", &appearance)
        .replace("{NEGATIVE_CLAUSE}", &neg_clause);
    (prompt, book.visual_negative_prompt.trim().to_string())
}

fn granularity_rule_text(granularity: ShotGranularity) -> &'static str {
    match granularity {
        ShotGranularity::OnDemand => {
            "【全文按需核心分镜（默认推荐）】先通读全章完整剧情，统筹识别全章前、中、后段所有重要的环境/地点/时间天气切换、重要人物登场或换装、以及核心动作与情绪高潮名场面。普通章节通常应规划 3~10 个覆盖全章脉络、细节极其饱满的代表性镜头（严禁只画开头几句而忽略后半章内容！）；较短或单一场景章节也至少必须输出 1 个全面呈现主场景与核心人物的镜头。同一场景下的平稳连续对话可合并入同一镜头。"
        }
        ShotGranularity::Smart => {
            "【紧凑动态漫分镜】节奏更紧凑丰富：通读全章后，每 2~5 句或约 6~15 秒（以及每次明显动作推进、对话焦点人物切换、近景特写、场景切换处）安排一个新镜头，细腻呈现连续剧情节奏。"
        }
        ShotGranularity::Paragraph => {
            "【按自然段一图模式】输入已标出每句所属自然段 `p1/p2/...`，请严格在每个新自然段的首句 `start_index` 切出新镜头（每个自然段恰好 1 个镜头）。"
        }
        ShotGranularity::Segment => {
            "【严格每句一图模式】请为输入中的每一条片段（`start_index: 1, 2, ..., N`）各输出 1 个独立镜头，同时严格维护同场景 `scene_id` 与 `use_prev_scene_ref` 以保持连贯。"
        }
    }
}

/// 将 LLM 批注阶段按需产出的稀疏 `visual_triggers` 转换为有序连续的章节分镜表：
/// - 每个触发点从其所在片段持续展示至下一个触发点之前；
/// - 首个触发点自动吸收章节开头至下一触发点前的所有片段，避免视频前段黑屏；
/// - 若模型判断整章均无必要出图（`triggers` 为空），返回空列表。
pub fn build_shots_from_visual_triggers(
    chapter_id: &str,
    segments: &[Segment],
    triggers: &[VisualTriggerItem],
    characters: &[Character],
) -> Vec<StoryboardShot> {
    let speakable: Vec<&Segment> = segments
        .iter()
        .filter(|s| !matches!(s.seg_type, SegmentType::SceneBreak | SegmentType::Title))
        .collect();
    if speakable.is_empty() || triggers.is_empty() {
        return Vec::new();
    }

    let pos_by_id: HashMap<&str, usize> = speakable
        .iter()
        .enumerate()
        .map(|(i, s)| (s.id.as_str(), i))
        .collect();

    let mut valid_char_ids: HashSet<String> = HashSet::new();
    let mut name_to_id: HashMap<String, String> = HashMap::new();
    for ch in characters {
        if ch.is_special {
            continue;
        }
        valid_char_ids.insert(ch.id.clone());
        name_to_id.insert(ch.name.trim().to_string(), ch.id.clone());
        for al in &ch.aliases {
            let t = al.trim();
            if !t.is_empty() {
                name_to_id.insert(t.to_string(), ch.id.clone());
            }
        }
    }

    // 映射到片段位置并按章节顺序排序去重
    let mut positioned: Vec<(usize, &VisualTriggerItem)> = Vec::new();
    let mut seen_pos: HashSet<usize> = HashSet::new();
    for tr in triggers {
        if tr.visual_prompt.trim().is_empty() {
            continue;
        }
        if let Some(&pos) = pos_by_id.get(tr.segment_id.trim())
            && seen_pos.insert(pos) {
                positioned.push((pos, tr));
            }
    }
    if positioned.is_empty() {
        return Vec::new();
    }
    positioned.sort_by_key(|(pos, _)| *pos);

    let mut shots = Vec::with_capacity(positioned.len());
    let mut scene_num = 0usize;
    let mut last_location = String::new();
    let mut last_time_weather = String::new();

    for (i, (pos, tr)) in positioned.iter().enumerate() {
        let start_idx = if i == 0 { 0 } else { *pos };
        let end_idx = if i + 1 < positioned.len() {
            positioned[i + 1].0
        } else {
            speakable.len()
        };
        if end_idx <= start_idx {
            continue;
        }
        let seg_ids: Vec<String> = speakable[start_idx..end_idx]
            .iter()
            .map(|s| s.id.clone())
            .collect();

        let loc = tr.location.trim().to_string();
        let tw = tr.time_weather.trim().to_string();
        let loc_changed = !loc.is_empty() && !last_location.is_empty() && loc != last_location;
        let is_new_scene = i == 0 || tr.scene_change || loc_changed;
        if is_new_scene {
            scene_num += 1;
        }
        if !loc.is_empty() {
            last_location = loc.clone();
        }
        if !tw.is_empty() {
            last_time_weather = tw.clone();
        }

        let mut char_ids: Vec<String> = Vec::new();
        for raw in &tr.characters {
            let key = raw.trim();
            if key.is_empty() {
                continue;
            }
            let resolved = if valid_char_ids.contains(key) {
                Some(key.to_string())
            } else {
                name_to_id.get(key).cloned()
            };
            if let Some(cid) = resolved
                && !char_ids.contains(&cid) {
                    char_ids.push(cid);
                }
            if char_ids.len() >= 3 {
                break;
            }
        }

        shots.push(StoryboardShot {
            id: format!("shot_{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            chapter_id: chapter_id.to_string(),
            shot_index: shots.len() as i32,
            scene_id: format!("sc_{:03}", scene_num.max(1)),
            segment_ids: seg_ids,
            start_ms: 0,
            end_ms: 0,
            location: if loc.is_empty() {
                last_location.clone()
            } else {
                loc
            },
            time_weather: if tw.is_empty() {
                last_time_weather.clone()
            } else {
                tw
            },
            shot_type: if tr.shot_type.trim().is_empty() {
                "中景".to_string()
            } else {
                tr.shot_type.trim().to_string()
            },
            character_ids: char_ids,
            visual_prompt: tr.visual_prompt.trim().to_string(),
            use_prev_scene_ref: !is_new_scene,
            status: ShotStatus::Pending,
            ..Default::default()
        });
    }

    shots
}

fn align_shots_locally(
    shots: &mut [StoryboardShot],
    entries: &[TimelineEntry],
    total_duration_ms: u64,
) {
    if shots.is_empty() || entries.is_empty() {
        return;
    }
    let by_seg: HashMap<&str, &TimelineEntry> = entries
        .iter()
        .map(|e| (e.segment_id.as_str(), e))
        .collect();
    for shot in shots.iter_mut() {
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
    let dur = total_duration_ms.max(shots.iter().map(|s| s.end_ms).max().unwrap_or(0));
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

fn parse_start_index(item: &Value) -> Option<usize> {
    let v = item.get("start_index").or_else(|| item.get("start_seg_index"))?;
    if let Some(u) = v.as_u64() {
        return Some(u as usize);
    }
    if let Some(i) = v.as_i64()
        && i >= 1 {
            return Some(i as usize);
        }
    if let Some(s) = v.as_str()
        && let Ok(u) = s.trim().trim_start_matches('#').parse::<usize>()
            && u >= 1 {
                return Some(u);
            }
    None
}

/// 将 LLM 返回的单批（或全章）分镜 JSON 严格校验与修复：
/// - 优先支持新版 `start_index` 锚点模式（1-based 序号自动无缝切分整章，零漏句、零 ID 拷贝开销）；
/// - 向后兼容旧版 `segment_ids` 数组模式；
/// - 确保非空批次至少输出 1 个完整覆盖的分镜镜头、顺序一致、无非法角色 ID。
pub fn validate_and_normalize_batch_shots(
    chapter_id: &str,
    batch_segs: &[Segment],
    raw_json: &Value,
    valid_char_ids: &HashSet<String>,
    char_name_to_id: &HashMap<String, String>,
    granularity: ShotGranularity,
    fallback_scene: &RollingSceneState,
) -> (Vec<StoryboardShot>, RollingSceneState) {
    let expected_ids: Vec<String> = batch_segs.iter().map(|s| s.id.clone()).collect();
    let expected_set: HashSet<&str> = expected_ids.iter().map(String::as_str).collect();
    let seg_by_id: HashMap<&str, &Segment> =
        batch_segs.iter().map(|s| (s.id.as_str(), s)).collect();

    let mut used: HashSet<String> = HashSet::new();
    let mut normalized: Vec<StoryboardShot> = Vec::new();
    let mut cur_scene_id = if fallback_scene.scene_id.is_empty() {
        "sc_001".to_string()
    } else {
        fallback_scene.scene_id.clone()
    };

    let parse_chars = |item: &Value| -> Vec<String> {
        let mut out = Vec::new();
        if let Some(arr) = item
            .get("character_ids")
            .or_else(|| item.get("characters"))
            .and_then(Value::as_array)
        {
            for v in arr {
                let Some(raw) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let resolved = if valid_char_ids.contains(raw) {
                    Some(raw.to_string())
                } else {
                    char_name_to_id.get(raw).cloned()
                };
                if let Some(cid) = resolved
                    && !out.contains(&cid) {
                        out.push(cid);
                    }
                if out.len() >= 3 {
                    break;
                }
            }
        }
        out
    };

    let raw_shots = raw_json.get("shots").and_then(Value::as_array);
    let uses_anchor_mode = raw_shots.is_some_and(|arr| {
        arr.iter().any(|it| parse_start_index(it).is_some())
            && !arr.iter().any(|it| {
                it.get("segment_ids")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
            })
    });

    if uses_anchor_mode && !batch_segs.is_empty() {
        let arr = raw_shots.unwrap();
        let n = batch_segs.len();
        let mut anchored: Vec<(usize, &Value)> = Vec::new();
        let mut seen_pos: HashSet<usize> = HashSet::new();
        for item in arr {
            let Some(idx1) = parse_start_index(item) else {
                continue;
            };
            let pos = idx1.saturating_sub(1).min(n - 1);
            if seen_pos.insert(pos) {
                anchored.push((pos, item));
            }
        }
        anchored.sort_by_key(|(pos, _)| *pos);

        for (i, (pos, item)) in anchored.iter().enumerate() {
            let start_pos = if i == 0 { 0 } else { *pos };
            let end_pos = if i + 1 < anchored.len() {
                anchored[i + 1].0
            } else {
                n
            };
            if end_pos <= start_pos {
                continue;
            }
            let seg_ids: Vec<String> = batch_segs[start_pos..end_pos]
                .iter()
                .map(|s| s.id.clone())
                .collect();
            for id in &seg_ids {
                used.insert(id.clone());
            }

            let scene_id = item
                .get("scene_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| cur_scene_id.clone());
            cur_scene_id = scene_id.clone();

            let location = item
                .get("location")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_scene.location)
                .trim()
                .to_string();
            let time_weather = item
                .get("time_weather")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_scene.time_weather)
                .trim()
                .to_string();
            let shot_type = item
                .get("shot_type")
                .and_then(Value::as_str)
                .unwrap_or("中景")
                .trim()
                .to_string();
            let mut visual_prompt = item
                .get("visual_prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if visual_prompt.is_empty() {
                let joined: String = batch_segs[start_pos..end_pos]
                    .iter()
                    .take(4)
                    .map(|s| s.raw_text.trim())
                    .collect::<Vec<_>>()
                    .join(" ");
                visual_prompt = format!("{location}，{time_weather}，{joined}");
            }
            let use_prev = item
                .get("use_prev_scene_ref")
                .and_then(Value::as_bool)
                .unwrap_or(
                    !normalized.is_empty()
                        && normalized.last().is_some_and(|p| p.scene_id == scene_id),
                );

            normalized.push(StoryboardShot {
                id: String::new(),
                chapter_id: chapter_id.to_string(),
                shot_index: 0,
                scene_id,
                segment_ids: seg_ids,
                location,
                time_weather,
                shot_type,
                character_ids: parse_chars(item),
                visual_prompt,
                use_prev_scene_ref: use_prev,
                status: ShotStatus::Pending,
                ..Default::default()
            });
        }
    } else if let Some(arr) = raw_shots {
        for item in arr {
            let mut seg_ids: Vec<String> = item
                .get("segment_ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|id| expected_set.contains(id) && !used.contains(*id))
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();

            if seg_ids.is_empty() {
                continue;
            }
            // Segment 粒度强制拆分
            if granularity == ShotGranularity::Segment && seg_ids.len() > 1 {
                seg_ids.truncate(1);
            }
            for id in &seg_ids {
                used.insert(id.clone());
            }

            let scene_id = item
                .get("scene_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| cur_scene_id.clone());
            cur_scene_id = scene_id.clone();

            let location = item
                .get("location")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_scene.location)
                .trim()
                .to_string();
            let time_weather = item
                .get("time_weather")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_scene.time_weather)
                .trim()
                .to_string();
            let shot_type = item
                .get("shot_type")
                .and_then(Value::as_str)
                .unwrap_or("中景")
                .trim()
                .to_string();
            let mut visual_prompt = item
                .get("visual_prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if visual_prompt.is_empty() {
                let joined: String = seg_ids
                    .iter()
                    .filter_map(|id| seg_by_id.get(id.as_str()).map(|s| s.raw_text.as_str()))
                    .collect::<Vec<_>>()
                    .join(" ");
                visual_prompt = format!("{location}，{time_weather}，{joined}");
            }
            let use_prev = item
                .get("use_prev_scene_ref")
                .and_then(Value::as_bool)
                .unwrap_or(
                    !normalized.is_empty()
                        && normalized.last().is_some_and(|p| p.scene_id == scene_id),
                );

            normalized.push(StoryboardShot {
                id: String::new(),
                chapter_id: chapter_id.to_string(),
                shot_index: 0,
                scene_id,
                segment_ids: seg_ids,
                location,
                time_weather,
                shot_type,
                character_ids: parse_chars(item),
                visual_prompt,
                use_prev_scene_ref: use_prev,
                status: ShotStatus::Pending,
                ..Default::default()
            });
        }
    }

    // 补齐任何被 LLM 遗漏的片段，保证 100% 覆盖；同时保证非空批次至少产出 1 个镜头
    let missing: Vec<&Segment> = batch_segs
        .iter()
        .filter(|s| !used.contains(&s.id))
        .collect();
    if !missing.is_empty() {
        if normalized.is_empty()
            && matches!(
                granularity,
                ShotGranularity::OnDemand | ShotGranularity::Smart
            )
        {
            // 保底生成 1 个覆盖整批/整章的综合镜头
            let mut cids = Vec::new();
            for seg in &missing {
                if valid_char_ids.contains(&seg.speaker_id) && !cids.contains(&seg.speaker_id) {
                    cids.push(seg.speaker_id.clone());
                    if cids.len() >= 3 {
                        break;
                    }
                }
            }
            let excerpt: String = missing
                .iter()
                .map(|s| s.raw_text.trim())
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(260)
                .collect();
            normalized.push(StoryboardShot {
                id: String::new(),
                chapter_id: chapter_id.to_string(),
                shot_index: 0,
                scene_id: cur_scene_id.clone(),
                segment_ids: missing.iter().map(|s| s.id.clone()).collect(),
                location: fallback_scene.location.clone(),
                time_weather: fallback_scene.time_weather.clone(),
                shot_type: "全景转中景".to_string(),
                character_ids: cids,
                visual_prompt: format!(
                    "{} {} 画面忠实呈现本段核心场景与人物状态：{}",
                    fallback_scene.location, fallback_scene.time_weather, excerpt
                )
                .trim()
                .to_string(),
                use_prev_scene_ref: false,
                status: ShotStatus::Pending,
                ..Default::default()
            });
        } else {
            for seg in missing {
                if matches!(
                    granularity,
                    ShotGranularity::Smart | ShotGranularity::OnDemand
                )
                    && let Some(last) = normalized.last_mut() {
                        last.segment_ids.push(seg.id.clone());
                        continue;
                    }
                let mut cids = Vec::new();
                if valid_char_ids.contains(&seg.speaker_id) {
                    cids.push(seg.speaker_id.clone());
                }
                normalized.push(StoryboardShot {
                    id: String::new(),
                    chapter_id: chapter_id.to_string(),
                    shot_index: 0,
                    scene_id: cur_scene_id.clone(),
                    segment_ids: vec![seg.id.clone()],
                    location: fallback_scene.location.clone(),
                    time_weather: fallback_scene.time_weather.clone(),
                    shot_type: "中景".to_string(),
                    character_ids: cids,
                    visual_prompt: format!(
                        "{} {} {}",
                        fallback_scene.location,
                        fallback_scene.time_weather,
                        seg.raw_text.trim()
                    )
                    .trim()
                    .to_string(),
                    use_prev_scene_ref: !normalized.is_empty(),
                    status: ShotStatus::Pending,
                    ..Default::default()
                });
            }
        }
    }

    // 解析末尾场景状态供下一批滚动承接
    let next_state = if let Some(es) = raw_json.get("ending_scene_state") {
        RollingSceneState {
            scene_id: es
                .get("scene_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| cur_scene_id.clone()),
            location: es
                .get("location")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_scene.location)
                .trim()
                .to_string(),
            time_weather: es
                .get("time_weather")
                .and_then(Value::as_str)
                .unwrap_or(&fallback_scene.time_weather)
                .trim()
                .to_string(),
            last_shot_summary: es
                .get("last_shot_summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        }
    } else if let Some(last) = normalized.last() {
        RollingSceneState {
            scene_id: last.scene_id.clone(),
            location: last.location.clone(),
            time_weather: last.time_weather.clone(),
            last_shot_summary: last.visual_prompt.chars().take(40).collect(),
        }
    } else {
        fallback_scene.clone()
    };

    (normalized, next_state)
}

pub struct StoryboardDirector {
    catalog: ResourceCatalog,
}

impl StoryboardDirector {
    pub fn new(catalog: ResourceCatalog) -> Self {
        Self { catalog }
    }

    fn batch_speakable_segments(segments: &[Segment], max_chars: usize, max_items: usize) -> Vec<Vec<Segment>> {
        let speakable: Vec<Segment> = segments
            .iter()
            .filter(|s| s.seg_type != SegmentType::SceneBreak && !s.raw_text.trim().is_empty())
            .cloned()
            .collect();
        let mut batches: Vec<Vec<Segment>> = Vec::new();
        let mut cur: Vec<Segment> = Vec::new();
        let mut cur_chars = 0usize;
        for seg in speakable {
            let len = seg.raw_text.chars().count();
            if !cur.is_empty() && (cur_chars + len > max_chars || cur.len() >= max_items) {
                batches.push(std::mem::take(&mut cur));
                cur_chars = 0;
            }
            cur_chars += len;
            cur.push(seg);
        }
        if !cur.is_empty() {
            batches.push(cur);
        }
        batches
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn plan_chapter(
        &self,
        book: &Book,
        chapter: &Chapter,
        segments: &[Segment],
        characters: &[Character],
        timeline: Option<&ChapterTimeline>,
        llm_client: &LlmClient,
        llm_limiter: Option<Arc<ConcurrencyLimiter>>,
        control_gate: Option<Arc<TaskControlGate>>,
        on_progress: Option<StoryboardChunkHook>,
    ) -> Result<StoryboardPlanResult, LlmError> {
        // 按分镜策略动态决定单次上下文窗口：
        // OnDemand / Smart 优先将整章全文（高达 14,000 字 / 260 句）一次性交给 LLM 全局统筹分镜！
        let (max_chars, max_items) = match book.shot_granularity {
            ShotGranularity::OnDemand => (14_000, 260),
            ShotGranularity::Smart => (10_000, 160),
            ShotGranularity::Paragraph => (6_000, 80),
            ShotGranularity::Segment => (2_600, 30),
        };
        let batches = Self::batch_speakable_segments(segments, max_chars, max_items);
        if batches.is_empty() {
            return Ok(StoryboardPlanResult {
                shots: Vec::new(),
                usage_logs: Vec::new(),
                cancelled: false,
            });
        }

        // 记录哪些片段之前紧跟 scene_break，方便在全文剧本中显式标出「--- 场景分隔 ---」
        let mut scene_break_before: HashSet<String> = HashSet::new();
        let mut saw_break = false;
        for s in segments {
            if s.seg_type == SegmentType::SceneBreak {
                saw_break = true;
            } else if !s.raw_text.trim().is_empty()
                && saw_break {
                    scene_break_before.insert(s.id.clone());
                    saw_break = false;
                }
        }
        let char_name_by_id: HashMap<&str, &str> = characters
            .iter()
            .map(|c| (c.id.as_str(), c.name.as_str()))
            .collect();

        let style_prompt = self
            .catalog
            .resolve_visual_style_prompt(&book.visual_style_preset, &book.visual_style_prompt);
        let template = self
            .catalog
            .load_prompt("storyboard_plan")
            .map_err(|e| LlmError::new(format!("加载分镜规划提示词失败：{e}"), None, false))?;
        let system_prompt =
            template.replace("{GRANULARITY_RULE}", granularity_rule_text(book.shot_granularity));

        let non_special_chars: Vec<&Character> =
            characters.iter().filter(|c| !c.is_special).collect();
        let valid_char_ids: HashSet<String> =
            non_special_chars.iter().map(|c| c.id.clone()).collect();
        let mut char_name_to_id: HashMap<String, String> = HashMap::new();
        for c in &non_special_chars {
            char_name_to_id.insert(c.name.clone(), c.id.clone());
            for a in &c.aliases {
                char_name_to_id.insert(a.clone(), c.id.clone());
            }
        }
        let chapter_full_text: String = segments
            .iter()
            .map(|s| s.raw_text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let chapter_speakers: HashSet<&str> =
            segments.iter().map(|s| s.speaker_id.as_str()).collect();
        let prompt_chars: Vec<&Character> = if non_special_chars.len() > 25 {
            non_special_chars
                .iter()
                .copied()
                .filter(|c| {
                    c.importance != "minor"
                        || chapter_speakers.contains(c.id.as_str())
                        || (!c.name.is_empty() && chapter_full_text.contains(&c.name))
                        || c.aliases
                            .iter()
                            .any(|a| !a.is_empty() && chapter_full_text.contains(a.as_str()))
                })
                .collect()
        } else {
            non_special_chars.clone()
        };
        let role_visual_json = serde_json::to_string(
            &prompt_chars
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "name": c.name,
                        "gender": c.gender.as_str(),
                        "age_group": c.age_group.as_str(),
                        "appearance": c.appearance_prompt,
                        "has_ref_image": !c.ref_image_path.is_empty(),
                    })
                })
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".into());

        let dur_by_seg: HashMap<&str, u64> = timeline
            .map(|tl| {
                tl.entries
                    .iter()
                    .map(|e| (e.segment_id.as_str(), e.end_ms.saturating_sub(e.start_ms)))
                    .collect()
            })
            .unwrap_or_default();

        let total_batches = batches.len();
        let mut all_shots: Vec<StoryboardShot> = Vec::new();
        let mut usage_logs: Vec<UsageLog> = Vec::new();
        let mut rolling_state = RollingSceneState {
            scene_id: "sc_001".to_string(),
            location: String::new(),
            time_weather: String::new(),
            last_shot_summary: String::new(),
        };

        for (b_idx, batch) in batches.into_iter().enumerate() {
            if let Some(gate) = &control_gate
                && !gate.wait_if_paused(&chapter.id).await {
                    return Ok(StoryboardPlanResult {
                        shots: all_shots,
                        usage_logs,
                        cancelled: true,
                    });
                }

            // 使用高密度自然可读的编号剧本格式，大幅节省 Token 并让 LLM 像读完整小说一样把握全局分镜
            let mut script_lines: Vec<String> = Vec::with_capacity(batch.len() + 8);
            for (i, s) in batch.iter().enumerate() {
                if scene_break_before.contains(&s.id) {
                    script_lines.push("--- 场景分隔 ---".to_string());
                }
                let idx1 = i + 1;
                let pk = extract_paragraph_key(&s.id).unwrap_or_default();
                let spk = char_name_by_id
                    .get(s.speaker_id.as_str())
                    .copied()
                    .unwrap_or(&s.speaker_id);
                let dur_sec = dur_by_seg
                    .get(s.id.as_str())
                    .copied()
                    .unwrap_or_else(|| (s.raw_text.chars().count() as u64).max(1) * 220)
                    as f64
                    / 1000.0;
                script_lines.push(format!(
                    "[#{idx1} | {pk} | {spk} | {dur_sec:.1}s] {}",
                    s.raw_text.trim()
                ));
            }

            let scope_label = if total_batches == 1 {
                format!("本章全文（共 {} 句，已完整提供全章内容）", batch.len())
            } else {
                format!(
                    "批次 {}/{}（本批共 {} 句）",
                    b_idx + 1,
                    total_batches,
                    batch.len()
                )
            };

            // 静态全书前缀（画风/画幅 + 角色视觉表）放最前，章节与批次变化部分放后面，最大化跨章 KV-Cache 命中
            let user_prompt = format!(
                "【全书画风与画幅】\n画风：{}\n画幅：{}\n\n【角色视觉表（填写 character_ids 时请使用这里的 id）】\n{}\n\n【本章信息】\n章节：第 {} 章 {}\n前情摘要：{}\n\n【上一批末尾场景状态】\n{}\n\n【待规划小说剧本 · {}】\n{}",
                style_prompt,
                book.aspect_ratio,
                role_visual_json,
                chapter.chapter_index,
                chapter.title,
                if chapter.summary.trim().is_empty() {
                    "无"
                } else {
                    chapter.summary.trim()
                },
                serde_json::to_string(&rolling_state).unwrap_or_else(|_| "{}".into()),
                scope_label,
                script_lines.join("\n"),
            );

            let mut messages = vec![
                ChatMessage {
                    role: "system".to_string(),
                    content: system_prompt.clone(),
                },
                ChatMessage {
                    role: "user".to_string(),
                    content: user_prompt,
                },
            ];

            // 若 LLM 首次误返回空 shots 数组，自动纠偏重试 1 次，确保产出真正详尽的全文分镜
            let mut final_data = json!({ "shots": [] });
            for attempt in 0..2u32 {
                let _permit = if let Some(limiter) = &llm_limiter {
                    match limiter
                        .acquire_with_gate(control_gate.as_deref(), &chapter.id)
                        .await
                    {
                        Some(p) => Some(p),
                        None => {
                            return Ok(StoryboardPlanResult {
                                shots: all_shots,
                                usage_logs,
                                cancelled: true,
                            });
                        }
                    }
                } else {
                    if let Some(gate) = &control_gate
                        && !gate.wait_if_paused(&chapter.id).await
                    {
                        return Ok(StoryboardPlanResult {
                            shots: all_shots,
                            usage_logs,
                            cancelled: true,
                        });
                    }
                    None
                };
                let _inflight = control_gate
                    .as_ref()
                    .map(|g| g.track_llm_inflight(&chapter.id));
                let call_meta = LlmCallMeta {
                    step_label: format!(
                        "全文分镜规划 第{}章 ({}/{}){}",
                        chapter.chapter_index,
                        b_idx + 1,
                        total_batches,
                        if attempt > 0 { " · 重试" } else { "" }
                    ),
                    stage: "storyboard_plan".to_string(),
                    chapter_id: chapter.id.clone(),
                    chunk_index: b_idx + 1,
                    chunk_total: total_batches,
                };

                let (data, resp) = if let Some(gate) = &control_gate {
                    tokio::select! {
                        _ = gate.wait_cancelled(&chapter.id) => {
                            drop(_inflight);
                            drop(_permit);
                            return Ok(StoryboardPlanResult {
                                shots: all_shots,
                                usage_logs,
                                cancelled: true,
                            });
                        }
                        res = llm_client.chat_json(&messages, None, call_meta) => res?
                    }
                } else {
                    llm_client.chat_json(&messages, None, call_meta).await?
                };
                drop(_inflight);
                drop(_permit);

                usage_logs.push(UsageLog {
                    provider: "llm".to_string(),
                    model: resp.model,
                    chapter_id: chapter.id.clone(),
                    input_units: resp.prompt_tokens,
                    cached_units: resp.cached_tokens,
                    output_units: resp.completion_tokens,
                    ..Default::default()
                });

                let has_shots = data
                    .get("shots")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty());
                final_data = data;
                if has_shots {
                    if let Some(cb) = &on_progress {
                        cb(
                            b_idx + 1,
                            total_batches,
                            resp.prompt_tokens,
                            resp.completion_tokens,
                        );
                    }
                    break;
                }
                if attempt == 0 {
                    messages.push(ChatMessage {
                        role: "user".to_string(),
                        content: "你上次输出的 `shots` 为空。请严格按 JSON 格式至少输出 1 个以上覆盖整章重要场景与人物、且每镜 `visual_prompt` 达到 180~320 字细节的完整分镜！".to_string(),
                    });
                }
            }

            let (mut batch_shots, next_state) = validate_and_normalize_batch_shots(
                &chapter.id,
                &batch,
                &final_data,
                &valid_char_ids,
                &char_name_to_id,
                book.shot_granularity,
                &rolling_state,
            );
            rolling_state = next_state;
            all_shots.append(&mut batch_shots);
        }

        // 统一编排 shot_index 与稳定 ID，并按音频时间轴对齐
        for (idx, shot) in all_shots.iter_mut().enumerate() {
            shot.shot_index = idx as i32;
            shot.id = format!("shot_{}_{:04}", chapter.id, idx);
        }
        if let Some(tl) = timeline {
            align_shots_locally(&mut all_shots, &tl.entries, tl.duration_ms);
        }

        Ok(StoryboardPlanResult {
            shots: all_shots,
            usage_logs,
            cancelled: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_storyboard_repairs_missing_segments_and_caps_characters() {
        let segs = vec![
            Segment {
                id: "c1-p1-s1".into(),
                raw_text: "雨夜破庙。".into(),
                speaker_id: "narrator".into(),
                ..Default::default()
            },
            Segment {
                id: "c1-p1-s2".into(),
                raw_text: "林风拔剑。".into(),
                speaker_id: "char_a".into(),
                ..Default::default()
            },
            Segment {
                id: "c1-p1-s3".into(),
                raw_text: "遗漏的一句。".into(),
                speaker_id: "char_b".into(),
                ..Default::default()
            },
        ];
        let mut valid = HashSet::new();
        for id in ["char_a", "char_b", "char_c", "char_d"] {
            valid.insert(id.to_string());
        }
        let mut name_map = HashMap::new();
        name_map.insert("林风".to_string(), "char_a".to_string());

        let raw = json!({
            "shots": [{
                "scene_id": "sc_001",
                "segment_ids": ["c1-p1-s1", "c1-p1-s2"],
                "location": "破庙",
                "time_weather": "雨夜",
                "shot_type": "全景",
                "character_ids": ["narrator", "林风", "char_b", "char_c", "char_d"],
                "use_prev_scene_ref": false,
                "visual_prompt": "雨夜破庙大殿，林风持剑而立"
            }],
            "ending_scene_state": {
                "scene_id": "sc_001",
                "location": "破庙",
                "time_weather": "雨夜",
                "last_shot_summary": "林风拔剑警戒"
            }
        });

        let (shots, next) = validate_and_normalize_batch_shots(
            "c1",
            &segs,
            &raw,
            &valid,
            &name_map,
            ShotGranularity::Smart,
            &RollingSceneState::default(),
        );
        assert_eq!(shots.len(), 1);
        // 遗漏的 s3 在 smart 模式下自动并入末镜，保证 100% 覆盖
        assert_eq!(shots[0].segment_ids, vec!["c1-p1-s1", "c1-p1-s2", "c1-p1-s3"]);
        // narrator 被过滤，且角色上限为 3
        assert_eq!(shots[0].character_ids, vec!["char_a", "char_b", "char_c"]);
        assert_eq!(next.scene_id, "sc_001");
    }

    #[test]
    fn builds_sparse_on_demand_shots_from_llm_triggers_and_body_base_sheet() {
        let segs = vec![
            Segment {
                id: "c1-p1-s1".into(),
                chapter_id: "c1".into(),
                seq_order: 0,
                seg_type: SegmentType::Narration,
                raw_text: "雨夜深巷，灯笼摇曳。".into(),
                ..Default::default()
            },
            Segment {
                id: "c1-p1-s2".into(),
                chapter_id: "c1".into(),
                seq_order: 1,
                seg_type: SegmentType::Dialogue,
                raw_text: "谁在那里？".into(),
                ..Default::default()
            },
            Segment {
                id: "c1-p2-s1".into(),
                chapter_id: "c1".into(),
                seq_order: 2,
                seg_type: SegmentType::Narration,
                raw_text: "画面切至金碧辉煌的议事大殿。".into(),
                ..Default::default()
            },
            Segment {
                id: "c1-p2-s2".into(),
                chapter_id: "c1".into(),
                seq_order: 3,
                seg_type: SegmentType::Dialogue,
                raw_text: "今夜必分胜负。".into(),
                ..Default::default()
            },
        ];
        let chars = vec![Character {
            id: "char_lin".into(),
            name: "林风".into(),
            aliases: vec!["风哥".into()],
            appearance_prompt: "身高182cm清瘦挺拔，剑眉星目，黑发束冠".into(),
            ..Default::default()
        }];
        let triggers = vec![
            VisualTriggerItem {
                segment_id: "c1-p1-s2".into(),
                scene_change: true,
                location: "青石深巷".into(),
                time_weather: "雨夜".into(),
                shot_type: "全景".into(),
                characters: vec!["风哥".into()],
                visual_prompt: "雨夜青石深巷，林风身披黑色斗篷伫立灯下".into(),
            },
            VisualTriggerItem {
                segment_id: "c1-p2-s1".into(),
                scene_change: true,
                location: "议事大殿".into(),
                time_weather: "烛火通明".into(),
                shot_type: "大远景".into(),
                characters: vec!["林风".into()],
                visual_prompt: "金碧辉煌的议事大殿内，林风换上青色锦袍步入厅中".into(),
            },
        ];

        let shots = build_shots_from_visual_triggers("c1", &segs, &triggers, &chars);
        assert_eq!(shots.len(), 2);
        // 首镜自动覆盖开头片段，防止章节前段黑屏
        assert_eq!(shots[0].segment_ids, vec!["c1-p1-s1", "c1-p1-s2"]);
        assert_eq!(shots[0].scene_id, "sc_001");
        assert!(!shots[0].use_prev_scene_ref);
        assert_eq!(shots[0].character_ids, vec!["char_lin"]);
        assert_eq!(shots[1].segment_ids, vec!["c1-p2-s1", "c1-p2-s2"]);
        assert_eq!(shots[1].scene_id, "sc_002");
        assert!(!shots[1].use_prev_scene_ref);

        // 空触发点应返回空（尊重 LLM 判断无需出图）
        assert!(build_shots_from_visual_triggers("c1", &segs, &[], &chars).is_empty());

        // 测试新版全文 start_index 锚点规划：自动从第 1 句覆盖至末尾，且空数组兜底至少 1 镜
        let valid: HashSet<String> = ["char_lin".to_string()].into_iter().collect();
        let name_map: HashMap<String, String> =
            [("林风".to_string(), "char_lin".to_string())].into_iter().collect();
        let anchor_json = json!({
            "shots": [
                {
                    "start_index": 1,
                    "scene_id": "sc_001",
                    "location": "青石深巷",
                    "time_weather": "雨夜",
                    "shot_type": "全景",
                    "character_ids": ["林风"],
                    "use_prev_scene_ref": false,
                    "visual_prompt": "雨夜青石深巷，灯笼在冷雨中微微摇晃，林风身披濡湿的玄色斗篷站立在巷口石阶旁"
                },
                {
                    "start_index": 3,
                    "scene_id": "sc_002",
                    "location": "议事大殿",
                    "time_weather": "烛火通明",
                    "shot_type": "大远景俯拍",
                    "character_ids": ["char_lin"],
                    "use_prev_scene_ref": false,
                    "visual_prompt": "金碧辉煌的议事大殿高悬赤金宫灯，林风换上青色织锦长袍步入厅中"
                }
            ]
        });
        let (anchor_shots, _) = validate_and_normalize_batch_shots(
            "c1",
            &segs,
            &anchor_json,
            &valid,
            &name_map,
            ShotGranularity::OnDemand,
            &RollingSceneState::default(),
        );
        assert_eq!(anchor_shots.len(), 2);
        assert_eq!(anchor_shots[0].segment_ids, vec!["c1-p1-s1", "c1-p1-s2"]);
        assert_eq!(anchor_shots[1].segment_ids, vec!["c1-p2-s1", "c1-p2-s2"]);

        // 空 shots 必须保底生成至少 1 个涵盖全章的镜头
        let (fallback_shots, _) = validate_and_normalize_batch_shots(
            "c1",
            &segs,
            &json!({ "shots": [] }),
            &valid,
            &name_map,
            ShotGranularity::OnDemand,
            &RollingSceneState::default(),
        );
        assert_eq!(fallback_shots.len(), 1);
        assert_eq!(fallback_shots[0].segment_ids.len(), 4);
    }

    #[tokio::test]
    async fn plan_chapter_respects_shared_llm_concurrency_limiter() {
        use novelvoice_domain::{LlmProfile, ProxySettings};
        use novelvoice_infra::PortablePaths;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let act_srv = Arc::clone(&active);
        let pk_srv = Arc::clone(&peak);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let act = Arc::clone(&act_srv);
                let pk = Arc::clone(&pk_srv);
                tokio::spawn(async move {
                    let cur = act.fetch_add(1, Ordering::SeqCst) + 1;
                    pk.fetch_max(cur, Ordering::SeqCst);
                    let mut buf = vec![0u8; 16384];
                    let _ = socket.read(&mut buf).await;
                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    let content = json!({
                        "shots": [{
                            "start_index": 1,
                            "scene_id": "sc_001",
                            "location": "街道",
                            "time_weather": "晴",
                            "shot_type": "中景",
                            "character_ids": [],
                            "use_prev_scene_ref": false,
                            "visual_prompt": "阳光洒落在青石板街道上"
                        }]
                    })
                    .to_string();
                    let body = json!({
                        "model": "mock-llm",
                        "choices": [{ "message": { "content": content } }],
                        "usage": { "prompt_tokens": 10, "completion_tokens": 10 }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.shutdown().await;
                    act.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let paths = PortablePaths::resolve(Some(&root), Some(&root.join("data")));
        let catalog = ResourceCatalog::load(paths).unwrap();
        let profile = LlmProfile {
            base_url: format!("http://{addr}/v1"),
            model: "mock-llm".to_string(),
            concurrency: 2,
            ..Default::default()
        };
        let proxy = ProxySettings {
            mode: "none".to_string(),
            ..Default::default()
        };
        let llm = Arc::new(LlmClient::new(profile, String::new(), catalog.clone(), proxy, None, None).unwrap());
        let limiter = ConcurrencyLimiter::new(2);
        let book = Book::default();
        let mut handles = Vec::new();
        for idx in 1..=5 {
            let dir = StoryboardDirector::new(catalog.clone());
            let b = book.clone();
            let cli = Arc::clone(&llm);
            let lim = Arc::clone(&limiter);
            handles.push(tokio::spawn(async move {
                let ch = Chapter {
                    id: format!("ch_{idx}"),
                    chapter_index: idx,
                    title: format!("第{idx}章"),
                    ..Default::default()
                };
                let segs = vec![Segment {
                    id: format!("ch_{idx}-p1-s1"),
                    chapter_id: ch.id.clone(),
                    raw_text: "晴日里的街道人声鼎沸。".to_string(),
                    speaker_id: "narrator".to_string(),
                    ..Default::default()
                }];
                dir.plan_chapter(&b, &ch, &segs, &[], None, &cli, Some(lim), None, None)
                    .await
                    .expect("plan_chapter should succeed")
            }));
        }
        for h in handles {
            let res = h.await.unwrap();
            assert!(!res.shots.is_empty());
        }
        assert_eq!(
            peak.load(Ordering::SeqCst),
            2,
            "多章并发分镜规划必须受共享 LLM 并发上限 2 约束"
        );
        srv.abort();
    }
}

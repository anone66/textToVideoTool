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

use crate::control::TaskControlGate;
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

/// 根据项目全局画风与角色资料构造标准定妆照生成提示词。
pub fn build_character_sheet_prompt(
    catalog: &ResourceCatalog,
    book: &Book,
    character: &Character,
) -> (String, String) {
    let style = catalog.resolve_visual_style_prompt(&book.visual_style_preset, &book.visual_style_prompt);
    let template = catalog.load_prompt("character_sheet").unwrap_or_else(|_| {
        "请生成标准正面单人角色定妆照。画风：{VISUAL_STYLE}；角色：{NAME}（{GENDER}/{AGE_GROUP}）；性格：{PERSONALITY}；外貌：{APPEARANCE}。纯色浅灰背景，无文字水印。{NEGATIVE_CLAUSE}".to_string()
    });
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
        format!(
            "符合「{}」身份气质的{}{}形象，五官清晰辨识度高，穿着整洁合体",
            character.name, age_zh, gender_zh
        )
    } else {
        character.appearance_prompt.trim().to_string()
    };
    let neg_clause = if book.visual_negative_prompt.trim().is_empty() {
        String::new()
    } else {
        format!("5. 避免出现：{}", book.visual_negative_prompt.trim())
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
        ShotGranularity::Smart => {
            "【智能分镜模式（默认）】按场景切换、动作推进、对话焦点变化与时长节奏合理合并相邻片段：通常每 2~5 条连续片段或约 6~15 秒合并为 1 个镜头；遇重要动作/情绪转折/换景可单句成镜，禁止过度细碎（不要每句短对话都单独切镜）。"
        }
        ShotGranularity::Paragraph => {
            "【按段落一图模式】输入片段已标注 `para_key`，请严格将同一 `para_key` 下的所有连续片段合并为恰好 1 个镜头，不同 `para_key` 拆为不同镜头。"
        }
        ShotGranularity::Segment => {
            "【严格每句一图模式】必须为输入【待规划片段】中的每一条片段单独输出 1 个镜头（每个 shot 的 `segment_ids` 长度严格为 1），同时严格维护同场景 `scene_id` 与 `use_prev_scene_ref` 以保持连续性。"
        }
    }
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

/// 将 LLM 返回的单批分镜 JSON 严格校验与修复：确保 100% 覆盖 `batch_segs`、顺序一致、无非法角色 ID。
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
        if let Some(arr) = item.get("character_ids").and_then(Value::as_array) {
            for v in arr {
                let Some(raw) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                let resolved = if valid_char_ids.contains(raw) {
                    Some(raw.to_string())
                } else {
                    char_name_to_id.get(raw).cloned()
                };
                if let Some(cid) = resolved {
                    if !out.contains(&cid) {
                        out.push(cid);
                    }
                }
                if out.len() >= 3 {
                    break;
                }
            }
        }
        out
    };

    if let Some(arr) = raw_json.get("shots").and_then(Value::as_array) {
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
                .unwrap_or(!normalized.is_empty() && normalized.last().is_some_and(|p| p.scene_id == scene_id));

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

    // 补齐任何被 LLM 遗漏的片段，保证 100% 覆盖
    let missing: Vec<&Segment> = batch_segs
        .iter()
        .filter(|s| !used.contains(&s.id))
        .collect();
    for seg in missing {
        if granularity == ShotGranularity::Smart {
            if let Some(last) = normalized.last_mut() {
                last.segment_ids.push(seg.id.clone());
                continue;
            }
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
        control_gate: Option<Arc<TaskControlGate>>,
        on_progress: Option<StoryboardChunkHook>,
    ) -> Result<StoryboardPlanResult, LlmError> {
        let batches = Self::batch_speakable_segments(segments, 2200, 30);
        if batches.is_empty() {
            return Ok(StoryboardPlanResult {
                shots: Vec::new(),
                usage_logs: Vec::new(),
                cancelled: false,
            });
        }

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
        let role_visual_json = serde_json::to_string(
            &non_special_chars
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
            if let Some(gate) = &control_gate {
                if !gate.wait_if_paused(&chapter.id).await {
                    return Ok(StoryboardPlanResult {
                        shots: all_shots,
                        usage_logs,
                        cancelled: true,
                    });
                }
            }

            let seg_items: Vec<Value> = batch
                .iter()
                .map(|s| {
                    let est_dur = dur_by_seg
                        .get(s.id.as_str())
                        .copied()
                        .unwrap_or_else(|| (s.raw_text.chars().count() as u64).max(1) * 220);
                    json!({
                        "id": s.id,
                        "para_key": extract_paragraph_key(&s.id).unwrap_or_default(),
                        "type": s.seg_type.as_str(),
                        "speaker_id": s.speaker_id,
                        "emotion": s.emotion,
                        "duration_ms": est_dur,
                        "text": s.raw_text,
                    })
                })
                .collect();

            let user_prompt = format!(
                "【全书画风与画幅】\n画风：{}\n画幅：{}\n章节：第 {} 章 {}\n前情摘要：{}\n\n【角色视觉表】\n{}\n\n【上一批末尾场景状态】\n{}\n\n【待规划片段（批次 {}/{}）】\n{}",
                style_prompt,
                book.aspect_ratio,
                chapter.chapter_index,
                chapter.title,
                if chapter.summary.trim().is_empty() {
                    "无"
                } else {
                    chapter.summary.trim()
                },
                role_visual_json,
                serde_json::to_string(&rolling_state).unwrap_or_else(|_| "{}".into()),
                b_idx + 1,
                total_batches,
                serde_json::to_string(&seg_items).unwrap_or_else(|_| "[]".into()),
            );

            let messages = vec![
                ChatMessage {
                    role: "system".to_string(),
                    content: system_prompt.clone(),
                },
                ChatMessage {
                    role: "user".to_string(),
                    content: user_prompt,
                },
            ];

            let _inflight = control_gate
                .as_ref()
                .map(|g| g.track_llm_inflight(&chapter.id));
            let call_meta = LlmCallMeta {
                step_label: format!(
                    "分镜规划 第{}章 ({}/{})",
                    chapter.chapter_index,
                    b_idx + 1,
                    total_batches
                ),
                stage: "storyboard_plan".to_string(),
                chapter_id: chapter.id.clone(),
                chunk_index: b_idx + 1,
                chunk_total: total_batches,
            };

            let (data, resp) = if let Some(gate) = &control_gate {
                tokio::select! {
                    _ = gate.wait_cancelled(&chapter.id) => {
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

            usage_logs.push(UsageLog {
                provider: "llm".to_string(),
                model: resp.model,
                chapter_id: chapter.id.clone(),
                input_units: resp.prompt_tokens,
                cached_units: resp.cached_tokens,
                output_units: resp.completion_tokens,
                ..Default::default()
            });

            let (mut batch_shots, next_state) = validate_and_normalize_batch_shots(
                &chapter.id,
                &batch,
                &data,
                &valid_char_ids,
                &char_name_to_id,
                book.shot_granularity,
                &rolling_state,
            );
            rolling_state = next_state;
            all_shots.append(&mut batch_shots);

            if let Some(cb) = &on_progress {
                cb(b_idx + 1, total_batches, resp.prompt_tokens, resp.completion_tokens);
            }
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
}

//! 单句 / 连续合句 Fish Audio 合成调度器（SHA-256 缓存复用、429 退避、401/402 停机、断点续传）。

use novelvoice_audio::probe_duration_fast;
use novelvoice_core::{
    FishAudioClient, FishErrorKind, InlineDictItem, SynthesizeRequest,
    compute_scene_carry_emotions, extract_paragraph_key, render_merged_segments_for_fish,
    render_segment_for_fish, resolve_voice_for_character,
};
use novelvoice_domain::{
    AppConfig, Book, Chapter, Clip, ClipStatus, Segment, SegmentType, UsageLog, VoiceAssignment,
};
use novelvoice_infra::ResourceCatalog;
use novelvoice_storage::{ClipCache, ClipCacheKeyInput, ProjectRepository, compute_clip_cache_key};
use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use crate::control::TaskControlGate;
use crate::rate_limiter::AdaptiveRateLimiter;

fn strong_end_punct_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[。！？!?…；;][”’」』》）\]】]*$").unwrap())
}

fn leadin_colon_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[：:]$").unwrap())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SynthesisSummary {
    pub total_clips: usize,
    pub done_clips: usize,
    pub cached_hits: usize,
    pub skipped_clips: usize,
    pub failed_clips: usize,
    pub total_bytes: usize,
    pub total_chars: usize,
    pub estimated_cost_usd: f64,
    pub halted_reason: String,
    pub halted_kind: String, // auth | insufficient_balance | cancelled | paused
}

pub struct PreparedChapterClips {
    pub clips: Vec<Clip>,
    pub dict_items_by_clip: HashMap<String, Vec<InlineDictItem>>,
    pub prosody_by_clip: HashMap<String, (f64, f64)>,
}

pub struct SynthesisScheduler {
    pub repo: Arc<ProjectRepository>,
    pub clip_cache: ClipCache,
    pub catalog: ResourceCatalog,
    pub config: AppConfig,
    pub fish_client: Arc<FishAudioClient>,
    global_halt: Mutex<Option<(String, String)>>,
}

impl SynthesisScheduler {
    pub fn new(
        repo: Arc<ProjectRepository>,
        clip_cache: ClipCache,
        catalog: ResourceCatalog,
        config: AppConfig,
        fish_client: Arc<FishAudioClient>,
    ) -> Self {
        Self {
            repo,
            clip_cache,
            catalog,
            config,
            fish_client,
            global_halt: Mutex::new(None),
        }
    }

    pub fn create_rate_limiter(&self) -> Arc<AdaptiveRateLimiter> {
        Arc::new(AdaptiveRateLimiter::new(
            self.config.fish.concurrency.max(1),
            self.config.fish.min_interval_ms,
        ))
    }

    pub fn prepare_chapter_clips(
        &self,
        book: &Book,
        chapter: &Chapter,
        segments: &[Segment],
        bypass_cache: bool,
    ) -> Result<PreparedChapterClips, String> {
        let chars_by_id: HashMap<String, _> = self
            .repo
            .list_characters()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|c| (c.id.clone(), c))
            .collect();
        let assignments = self
            .repo
            .list_voice_assignments()
            .map_err(|e| e.to_string())?;
        let dict_entries = self.repo.list_dict_entries().map_err(|e| e.to_string())?;
        let existing_by_seg: HashMap<String, Clip> = self
            .repo
            .list_clips(&chapter.id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|c| (c.segment_id.clone(), c))
            .collect();

        let fish_cfg = &self.config.fish;
        let model_id = if book.fish_model.is_empty() {
            fish_cfg.model.as_str()
        } else {
            book.fish_model.as_str()
        };
        let safe_latency = self
            .fish_client
            .resolve_safe_latency(model_id, &fish_cfg.latency);
        let carry_emotions = if fish_cfg.carry_scene_emotion {
            compute_scene_carry_emotions(segments, &self.catalog, 2)
        } else {
            HashMap::new()
        };
        let wants_subtitles =
            self.config.subtitle.export_srt || self.config.subtitle.export_lrc;
        let merge_enabled = fish_cfg.merge_short_narration
            && !(wants_subtitles && self.config.subtitle.disable_merge_for_exact_timing);
        let merge_limit = fish_cfg.merge_max_chars.max(120);
        let valid_sfx = self.catalog.sfx();

        let narrator_fallback = chars_by_id
            .get("narrator")
            .cloned()
            .unwrap_or_default();

        // 1. 解析每个片段音色与可朗读性
        let mut seg_meta: Vec<(&Segment, VoiceAssignment, bool)> = Vec::with_capacity(segments.len());
        for seg in segments {
            let character = chars_by_id
                .get(&seg.speaker_id)
                .unwrap_or(&narrator_fallback);
            let va = resolve_voice_for_character(character, &assignments, &self.config.voice_pool);
            let carry = carry_emotions.get(&seg.id).map(String::as_str).unwrap_or("");
            let single = render_segment_for_fish(
                seg,
                model_id,
                &self.catalog,
                Some(&va),
                &dict_entries,
                self.config.annotation.strip_dialogue_quotes,
                self.config.annotation.max_tags_per_segment,
                carry,
            );
            seg_meta.push((seg, va, single.is_speakable));
        }

        // 2. 连续短旁白/同角色片段合组
        let mut groups: Vec<(Vec<Segment>, VoiceAssignment, bool)> = Vec::new();
        for (seg, va, speakable) in seg_meta {
            if !speakable {
                groups.push((vec![seg.clone()], va, false));
                continue;
            }
            let can_append = if let Some((prev_segs, prev_va, true)) = groups.last() {
                if !merge_enabled {
                    false
                } else {
                    let prev_seg = prev_segs.last().unwrap();
                    let prev_chars: usize = prev_segs
                        .iter()
                        .map(|s| {
                            if s.annotated_text.trim().is_empty() {
                                s.raw_text.trim().chars().count()
                            } else {
                                s.annotated_text.trim().chars().count()
                            }
                        })
                        .sum();
                    let next_len = if seg.annotated_text.trim().is_empty() {
                        seg.raw_text.trim().chars().count()
                    } else {
                        seg.annotated_text.trim().chars().count()
                    };
                    let prev_len = if prev_seg.annotated_text.trim().is_empty() {
                        prev_seg.raw_text.trim().chars().count()
                    } else {
                        prev_seg.annotated_text.trim().chars().count()
                    };

                    let same_voice = prev_seg.speaker_id == seg.speaker_id
                        && prev_va.reference_id == va.reference_id
                        && (prev_va.speed - va.speed).abs() <= 1e-3
                        && (prev_va.volume_db - va.volume_db).abs() <= 1e-3
                        && prev_va.default_direction.trim() == va.default_direction.trim();

                    let basic_ok = !matches!(prev_seg.seg_type, SegmentType::Title | SegmentType::SceneBreak)
                        && !matches!(seg.seg_type, SegmentType::Title | SegmentType::SceneBreak)
                        && prev_seg.pause_after_ms < 750
                        && same_voice
                        && (seg.sfx_before.is_empty() || !valid_sfx.contains(&seg.sfx_before))
                        && (prev_seg.emotion.trim().is_empty()
                            || seg.emotion.trim().is_empty()
                            || prev_seg.emotion.trim().eq_ignore_ascii_case(seg.emotion.trim()))
                        && !leadin_colon_re().is_match(prev_seg.raw_text.trim())
                        && (prev_chars + next_len) <= merge_limit;

                    if !basic_ok {
                        false
                    } else {
                        let prev_pk = extract_paragraph_key(&prev_seg.id);
                        let next_pk = extract_paragraph_key(&seg.id);
                        let is_cross_para = prev_pk.is_some() && next_pk.is_some() && prev_pk != next_pk;
                        if is_cross_para {
                            prev_seg.seg_type != SegmentType::Dialogue
                                && seg.seg_type != SegmentType::Dialogue
                                && strong_end_punct_re().is_match(prev_seg.raw_text.trim())
                                && prev_len <= 110
                                && next_len <= 110
                        } else {
                            true
                        }
                    }
                }
            } else {
                false
            };

            if can_append {
                groups.last_mut().unwrap().0.push(seg.clone());
            } else {
                groups.push((vec![seg.clone()], va, true));
            }
        }

        // 3. 构造 Leader Clip 与 Follower SKIPPED Clip
        let mut clips = Vec::new();
        let mut dict_items_by_clip = HashMap::new();
        let mut prosody_by_clip = HashMap::new();

        for (group_segs, va, is_speakable) in groups {
            let leader = &group_segs[0];
            let leader_clip_id = format!("clip_{}", leader.id);
            prosody_by_clip.insert(leader_clip_id.clone(), (va.speed, va.volume_db));

            if !is_speakable {
                clips.push(Clip {
                    id: leader_clip_id,
                    chapter_id: chapter.id.clone(),
                    segment_id: leader.id.clone(),
                    reference_id: va.reference_id.clone(),
                    fish_model: model_id.to_string(),
                    status: ClipStatus::Skipped,
                    ..Default::default()
                });
                continue;
            }

            let rendered = render_merged_segments_for_fish(
                &group_segs,
                model_id,
                &self.catalog,
                Some(&va),
                &dict_entries,
                self.config.annotation.strip_dialogue_quotes,
                self.config.annotation.max_tags_per_segment,
                &carry_emotions,
            );
            let cache_key = compute_clip_cache_key(&ClipCacheKeyInput {
                rendered_text: &rendered.text,
                reference_id: &va.reference_id,
                fish_model: model_id,
                speed: va.speed,
                volume_db: va.volume_db,
                latency: &safe_latency,
                normalize: fish_cfg.normalize,
                audio_format: &fish_cfg.format,
                mp3_bitrate: fish_cfg.mp3_bitrate,
                sample_rate: fish_cfg.sample_rate,
                dict_hash: &rendered.dict_hash,
                temperature: Some(fish_cfg.temperature),
                top_p: Some(fish_cfg.top_p),
            });

            let cached_path = if bypass_cache {
                None
            } else {
                self.clip_cache.get(&cache_key, &fish_cfg.format)
            };

            let (status, file_path, duration_sec) = if let Some(cp) = cached_path {
                let dur = existing_by_seg
                    .get(&leader.id)
                    .filter(|c| c.cache_key == cache_key && c.duration_sec > 0.0)
                    .map(|c| c.duration_sec)
                    .unwrap_or_else(|| probe_duration_fast(&cp));
                (ClipStatus::Done, cp.to_string_lossy().to_string(), dur)
            } else {
                (ClipStatus::Pending, String::new(), 0.0)
            };

            dict_items_by_clip.insert(leader_clip_id.clone(), rendered.inline_dict_items);
            clips.push(Clip {
                id: leader_clip_id.clone(),
                chapter_id: chapter.id.clone(),
                segment_id: leader.id.clone(),
                rendered_text: rendered.text,
                reference_id: va.reference_id.clone(),
                fish_model: model_id.to_string(),
                cache_key,
                file_path,
                duration_sec,
                utf8_bytes: rendered.utf8_bytes as i64,
                status,
                ..Default::default()
            });

            for follower in &group_segs[1..] {
                clips.push(Clip {
                    id: format!("clip_{}", follower.id),
                    chapter_id: chapter.id.clone(),
                    segment_id: follower.id.clone(),
                    reference_id: va.reference_id.clone(),
                    fish_model: model_id.to_string(),
                    cache_key: format!("merged:{leader_clip_id}"),
                    status: ClipStatus::Skipped,
                    ..Default::default()
                });
            }
        }

        self.repo.upsert_clips(&clips).map_err(|e| e.to_string())?;
        Ok(PreparedChapterClips {
            clips,
            dict_items_by_clip,
            prosody_by_clip,
        })
    }

    /// 回调参数：`(done_clips, total_clips, delta_chars, delta_utf8_bytes)`。
    pub async fn synthesize_chapter(
        self: &Arc<Self>,
        book: &Book,
        chapter: &Chapter,
        segments: &[Segment],
        limiter: Arc<AdaptiveRateLimiter>,
        control_gate: Arc<TaskControlGate>,
        bypass_cache: bool,
        on_clip_done: Option<Arc<dyn Fn(usize, usize, i64, i64) + Send + Sync>>,
    ) -> Result<SynthesisSummary, String> {
        let prepared = self.prepare_chapter_clips(book, chapter, segments, bypass_cache)?;
        let mut summary = SynthesisSummary {
            total_clips: prepared
                .clips
                .iter()
                .filter(|c| c.status != ClipStatus::Skipped)
                .count(),
            skipped_clips: prepared
                .clips
                .iter()
                .filter(|c| c.status == ClipStatus::Skipped)
                .count(),
            ..Default::default()
        };

        let mut pending = Vec::new();
        let mut cached_chars = 0i64;
        let mut cached_bytes = 0i64;
        for clip in prepared.clips {
            match clip.status {
                ClipStatus::Done => {
                    let chars = clip.rendered_text.chars().count() as i64;
                    let bytes = clip.utf8_bytes.max(0);
                    summary.done_clips += 1;
                    summary.cached_hits += 1;
                    summary.total_chars += chars as usize;
                    summary.total_bytes += bytes as usize;
                    cached_chars += chars;
                    cached_bytes += bytes;
                }
                ClipStatus::Pending | ClipStatus::Failed | ClipStatus::Running => {
                    pending.push(clip);
                }
                ClipStatus::Skipped => {}
            }
        }

        if let Some(cb) = &on_clip_done {
            cb(summary.done_clips, summary.total_clips, cached_chars, cached_bytes);
        }

        if pending.is_empty() {
            return Ok(summary);
        }

        let summary_shared = Arc::new(Mutex::new(summary));
        let dict_map = Arc::new(prepared.dict_items_by_clip);
        let prosody_map = Arc::new(prepared.prosody_by_clip);
        let chapter_id = chapter.id.clone();

        let mut handles = Vec::with_capacity(pending.len());
        let total_pending = pending.len();
        let ch_index = chapter.chapter_index;
        let ch_title = chapter.title.clone();
        for (idx0, clip) in pending.into_iter().enumerate() {
            let sched = Arc::clone(self);
            let lim = Arc::clone(&limiter);
            let gate = Arc::clone(&control_gate);
            let sum_m = Arc::clone(&summary_shared);
            let dicts = Arc::clone(&dict_map);
            let prosodies = Arc::clone(&prosody_map);
            let ch_id = chapter_id.clone();
            let cb = on_clip_done.clone();
            let step_label = format!(
                "{ch_index:03} {ch_title} · 句 {}/{total_pending}",
                idx0 + 1
            );

            handles.push(tokio::spawn(async move {
                let mut attempts = 0i32;
                let mut network_failures = 0i32;
                let max_attempts = 5;
                while attempts < max_attempts {
                    if sched.global_halt.lock().is_some() {
                        return;
                    }
                    let was_paused = gate.is_paused(&ch_id);
                    if !gate.wait_if_paused(&ch_id).await {
                        return;
                    }
                    if was_paused {
                        // 从暂停恢复后自动刷新最新系统代理配置，确保恢复网络或打开代理后立刻连通
                        let _ = sched.fish_client.refresh_proxy_client();
                        network_failures = 0;
                        attempts = 0;
                    }
                    let acquired = tokio::select! {
                        _ = gate.wait_cancelled(&ch_id) => false,
                        _ = lim.acquire() => true,
                    };
                    if !acquired {
                        return;
                    }
                    if gate.is_cancelled(&ch_id) {
                        lim.release().await;
                        return;
                    }
                    if gate.is_paused(&ch_id) {
                        lim.release().await;
                        continue;
                    }

                    let _inflight = gate.track_fish_inflight(&ch_id);
                    let _ = sched
                        .repo
                        .update_clip_result(&clip.id, ClipStatus::Running, None, None, Some(attempts), None);

                    let (speed, volume_db) = prosodies.get(&clip.id).copied().unwrap_or((1.0, 0.0));
                    let inline_dict_items = dicts.get(&clip.id).cloned().unwrap_or_default();

                    let synth_req = SynthesizeRequest {
                        text: clip.rendered_text.clone(),
                        reference_id: clip.reference_id.clone(),
                        model_id: Some(clip.fish_model.clone()),
                        speed,
                        volume_db,
                        inline_dict_items,
                        chapter_id: ch_id.clone(),
                        clip_id: clip.id.clone(),
                        step_label: step_label.clone(),
                        attempt: (attempts + 1) as u32,
                        max_attempts: max_attempts as u32,
                        ..Default::default()
                    };
                    let synth_fut = sched.fish_client.synthesize(&synth_req);
                    let res = tokio::select! {
                        _ = gate.wait_cancelled(&ch_id) => {
                            lim.release().await;
                            let _ = sched.repo.update_clip_result(
                                &clip.id,
                                ClipStatus::Pending,
                                None,
                                None,
                                Some(attempts),
                                Some("任务已中止"),
                            );
                            return;
                        }
                        r = synth_fut => r,
                    };

                    lim.release().await;

                    match res {
                        Ok(audio_bytes) => {
                            lim.report_success().await;
                            let ext = &sched.config.fish.format;
                            match sched.clip_cache.put_bytes(&clip.cache_key, &audio_bytes, ext) {
                                Ok(saved_path) => {
                                    let dur = probe_duration_fast(&saved_path);
                                    let path_str = saved_path.to_string_lossy().to_string();
                                    let clip_chars = clip.rendered_text.chars().count() as i64;
                                    let clip_bytes = clip.utf8_bytes.max(0);
                                    let _ = sched.repo.update_clip_result(
                                        &clip.id,
                                        ClipStatus::Done,
                                        Some(&path_str),
                                        Some(dur),
                                        Some(attempts),
                                        Some(""),
                                    );
                                    let _ = sched.repo.add_usage_log(&UsageLog {
                                        provider: "fish".to_string(),
                                        model: clip.fish_model.clone(),
                                        chapter_id: ch_id.clone(),
                                        input_units: clip_bytes,
                                        output_units: clip_chars,
                                        ..Default::default()
                                    });
                                    let (done, total) = {
                                        let mut s = sum_m.lock();
                                        s.done_clips += 1;
                                        s.total_bytes += clip_bytes as usize;
                                        s.total_chars += clip_chars as usize;
                                        (s.done_clips, s.total_clips)
                                    };
                                    if let Some(f) = &cb {
                                        f(done, total, clip_chars, clip_bytes);
                                    }
                                    return;
                                }
                                Err(e) => {
                                    let _ = sched.repo.update_clip_result(
                                        &clip.id,
                                        ClipStatus::Failed,
                                        None,
                                        None,
                                        Some(attempts),
                                        Some(&format!("写入音频缓存失败：{e}")),
                                    );
                                    sum_m.lock().failed_clips += 1;
                                    return;
                                }
                            }
                        }
                        Err(err) => {
                            attempts += 1;
                            match err.kind {
                                FishErrorKind::Auth => {
                                    *sched.global_halt.lock() =
                                        Some(("auth".to_string(), err.message.clone()));
                                    let _ = sched.repo.update_clip_result(
                                        &clip.id,
                                        ClipStatus::Failed,
                                        None,
                                        None,
                                        Some(attempts),
                                        Some(&err.message),
                                    );
                                    sum_m.lock().failed_clips += 1;
                                    return;
                                }
                                FishErrorKind::InsufficientBalance => {
                                    *sched.global_halt.lock() = Some((
                                        "insufficient_balance".to_string(),
                                        err.message.clone(),
                                    ));
                                    let _ = sched.repo.update_clip_result(
                                        &clip.id,
                                        ClipStatus::Failed,
                                        None,
                                        None,
                                        Some(attempts),
                                        Some(&err.message),
                                    );
                                    sum_m.lock().failed_clips += 1;
                                    return;
                                }
                                FishErrorKind::RateLimit => {
                                    let _backoff = lim.report_rate_limit(attempts as u32).await;
                                    if attempts >= max_attempts {
                                        let _ = sched.repo.update_clip_result(
                                            &clip.id,
                                            ClipStatus::Failed,
                                            None,
                                            None,
                                            Some(attempts),
                                            Some(&err.message),
                                        );
                                        sum_m.lock().failed_clips += 1;
                                        return;
                                    }
                                }
                                FishErrorKind::Network => {
                                    network_failures += 1;
                                    // 每次网络失败都重新探测一次最新系统代理（防止用户刚打开/切换代理）
                                    let _ = sched.fish_client.refresh_proxy_client();
                                    if network_failures >= 2 {
                                        // 连续无法连接 Fish Audio：自动优雅暂停并保留本句，等待网络/代理恢复后点「继续队列」无缝续传
                                        let _ = sched.repo.update_clip_result(
                                            &clip.id,
                                            ClipStatus::Pending,
                                            None,
                                            None,
                                            Some(0),
                                            Some("网络中断已暂停，恢复网络后点「继续队列」自动续传"),
                                        );
                                        gate.request_pause_all_with_reason(
                                            "无法连接 Fish Audio，队列已自动暂停；请恢复网络或代理后点击「继续队列」无缝续传",
                                        );
                                        attempts = 0;
                                        network_failures = 0;
                                        continue;
                                    }
                                    tokio::select! {
                                        _ = gate.wait_cancelled(&ch_id) => return,
                                        _ = tokio::time::sleep(std::time::Duration::from_millis(1200)) => {}
                                    }
                                }
                                _ => {
                                    if attempts >= max_attempts {
                                        let _ = sched.repo.update_clip_result(
                                            &clip.id,
                                            ClipStatus::Failed,
                                            None,
                                            None,
                                            Some(attempts),
                                            Some(&err.message),
                                        );
                                        sum_m.lock().failed_clips += 1;
                                        return;
                                    }
                                    tokio::select! {
                                        _ = gate.wait_cancelled(&ch_id) => return,
                                        _ = tokio::time::sleep(std::time::Duration::from_millis(
                                            600 * attempts as u64,
                                        )) => {}
                                    }
                                }
                            }
                        }
                    }
                }
            }));
        }

        for h in handles {
            let _ = h.await;
        }

        let mut final_sum = summary_shared.lock().clone();
        if let Some((kind, reason)) = self.global_halt.lock().clone() {
            final_sum.halted_kind = kind;
            final_sum.halted_reason = reason;
        } else if control_gate.is_cancelled(&chapter.id) {
            final_sum.halted_kind = "cancelled".to_string();
            final_sum.halted_reason = "任务已中止".to_string();
        }
        Ok(final_sum)
    }
}

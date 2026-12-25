//! 章节音频拼装、多核并行片段预处理、BGM 混音、广播级双遍母带与结构化批量导出引擎。

use novelvoice_domain::{
    AudioExportSettings, BgmMode, Chapter, Clip, ClipStatus, MasteringPreset, Segment, SegmentType,
    SubtitleCue, SubtitleSettings, TimelineEntry,
};
use rayon::prelude::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use crate::decode::{AudioBufferF32, AudioError, decode_audio_to_f32_stereo};
use crate::dsp::{
    ClipDspProfile, TARGET_SAMPLE_RATE, dsp_profile_for_segment, level_clip_rms_with_profile,
    master_ebu_r128_two_pass_with_progress, mix_bgm_with_ducking_in_place, resample_stereo,
    trim_silence_and_fade_with_profile,
};
use crate::encode::{
    AudioMetadata, encode_mp3_with_lyrics_progress, encode_wav_with_progress,
};
use crate::subtitle::{
    allocate_clip_group_timings, build_subtitle_cues, write_lrc_file, write_srt_file,
};

fn invalid_win_filename_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[\\/:*?"<>|\r\n\t]+"#).unwrap())
}

fn para_key_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"-(p\d+)-").unwrap())
}

fn leadin_colon_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[：:]$").unwrap())
}

fn strong_end_punct_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[。！？!?…；;][”’」』》）\]】]*$").unwrap())
}

pub fn sanitize_filename(name: &str, max_len: usize) -> String {
    let cleaned = invalid_win_filename_re()
        .replace_all(name, "_")
        .trim_matches([' ', '.'])
        .to_string();
    let base = if cleaned.is_empty() {
        "chapter".to_string()
    } else {
        cleaned
    };
    base.chars().take(max_len).collect()
}

pub fn default_worker_threads() -> usize {
    let total = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    ((total * 3) / 4).max(1)
}

pub fn resolve_worker_threads(configured: i32) -> usize {
    let total = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    if configured <= 0 {
        default_worker_threads()
    } else {
        (configured as usize).clamp(1, total)
    }
}

/// 按 CPU 核数计算默认母带导出并行章节数（2 核→1，4 核→2，8 核→4，12+ 核→6），
/// 在充分释放多核 R128 / LAME MP3 吞吐的同时避免长章节浮点缓冲撑爆内存。
pub fn default_export_concurrency() -> usize {
    let total = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    if total <= 2 {
        1
    } else {
        (total / 2).clamp(2, 6)
    }
}

/// 解析母带导出并行章节数：`configured <= 0` 为按 CPU 核数自动分配，否则限制在 `1..=16`。
pub fn resolve_export_concurrency(configured: i32) -> usize {
    if configured <= 0 {
        default_export_concurrency()
    } else {
        (configured as usize).clamp(1, 16)
    }
}

/// 单章母带导出实时细粒度进度事件。
#[derive(Debug, Clone)]
pub struct ExportProgress {
    pub phase: &'static str,
    pub phase_label: &'static str,
    pub percent: u8,
    pub step_done: usize,
    pub step_total: usize,
    pub detail: String,
}

pub type ExportProgressHook = Arc<dyn Fn(ExportProgress) + Send + Sync>;

fn extract_paragraph_key(segment_id: &str) -> Option<&str> {
    para_key_re()
        .captures(segment_id)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
}

fn resolve_effective_pause_ms(
    seg: &Segment,
    next_seg: Option<&Segment>,
    export_settings: &AudioExportSettings,
) -> i32 {
    if seg.seg_type == SegmentType::SceneBreak {
        return if seg.pause_after_ms > 0 {
            seg.pause_after_ms.clamp(0, 3000)
        } else {
            export_settings.pause_scene_break_ms.clamp(0, 3000)
        };
    }
    if seg.seg_type == SegmentType::Title {
        return if seg.pause_after_ms > 0 {
            seg.pause_after_ms.clamp(0, 3000)
        } else {
            export_settings.pause_paragraph_ms.clamp(0, 3000)
        };
    }

    // 优先完全尊重模型动态标注或用户审校设置的 pause_after_ms（含 0ms 无缝衔接与紧促短停顿），
    // 仅当未赋值（< 0）时回退到全局兜底规则。
    if seg.pause_after_ms >= 0 {
        return seg.pause_after_ms.clamp(0, 3000);
    }

    let Some(next) = next_seg else {
        return export_settings.pause_paragraph_ms.max(0);
    };

    let cur_pk = extract_paragraph_key(&seg.id);
    let next_pk = extract_paragraph_key(&next.id);
    let has_para_meta = cur_pk.is_some() && next_pk.is_some();

    if has_para_meta && cur_pk != next_pk {
        return export_settings.pause_paragraph_ms.max(0);
    }

    let speaker_changed = seg.speaker_id != next.speaker_id || seg.seg_type != next.seg_type;
    if speaker_changed {
        let raw_stripped = seg.raw_text.trim();
        if seg.seg_type == SegmentType::Narration && leadin_colon_re().is_match(raw_stripped) {
            return 240.max((export_settings.pause_speaker_switch_ms as f64 * 0.65) as i32);
        }
        return export_settings.pause_speaker_switch_ms.max(0);
    }

    if has_para_meta && strong_end_punct_re().is_match(seg.raw_text.trim()) {
        return export_settings.pause_sentence_ms.max(0);
    }

    export_settings.pause_sentence_ms.max(0)
}

#[derive(Debug, Clone)]
pub struct AudioMixPlan {
    pub bgm_mode: BgmMode,
    pub fixed_bgm_path: Option<PathBuf>,
    pub bgm_volume_db: f64,
    pub fade_in_sec: f64,
    pub fade_out_sec: f64,
    pub tail_hold_sec: f64,
    pub enable_auto_ducking: bool,
}

impl Default for AudioMixPlan {
    fn default() -> Self {
        Self {
            bgm_mode: BgmMode::Off,
            fixed_bgm_path: None,
            bgm_volume_db: -18.0,
            fade_in_sec: 2.0,
            fade_out_sec: 3.0,
            tail_hold_sec: 1.5,
            enable_auto_ducking: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AssembleResult {
    pub output_path: PathBuf,
    pub duration_sec: f64,
    pub duration_ms: u64,
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
    pub timeline_entries: Vec<TimelineEntry>,
    pub subtitle_cues: Vec<SubtitleCue>,
    pub srt_path: Option<PathBuf>,
    pub lrc_path: Option<PathBuf>,
}

enum TimelineItem {
    ClipGroup {
        clip_path: PathBuf,
        segment_indices: Vec<usize>,
    },
    SilenceMs(u32),
}

pub struct AudioEngine;

impl AudioEngine {
    /// 纯 Rust 多核浮点管线：解码 → 重采样 → 气口静音裁剪与微淡入淡出 → 片段 RMS 均衡
    /// → 语义停顿拼装 → BGM 混音与侧链闪避 → 真双遍 EBU R128 母带 → 高品质编码 & ID3 标签。
    #[allow(clippy::too_many_arguments)]
    pub fn assemble_chapter(
        segments: &[Segment],
        clips_by_segment: &HashMap<String, Clip>,
        output_path: &Path,
        export_settings: &AudioExportSettings,
        mix_plan: Option<&AudioMixPlan>,
        meta: &AudioMetadata,
        thread_budget: Option<usize>,
    ) -> Result<AssembleResult, AudioError> {
        Self::assemble_chapter_with_subtitles(
            segments,
            clips_by_segment,
            output_path,
            export_settings,
            mix_plan,
            meta,
            thread_budget,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn assemble_chapter_with_subtitles(
        segments: &[Segment],
        clips_by_segment: &HashMap<String, Clip>,
        output_path: &Path,
        export_settings: &AudioExportSettings,
        mix_plan: Option<&AudioMixPlan>,
        meta: &AudioMetadata,
        thread_budget: Option<usize>,
        speaker_names: Option<&HashMap<String, String>>,
        subtitle_settings: Option<&SubtitleSettings>,
    ) -> Result<AssembleResult, AudioError> {
        Self::assemble_chapter_with_progress(
            segments,
            clips_by_segment,
            output_path,
            export_settings,
            mix_plan,
            meta,
            thread_budget,
            speaker_names,
            subtitle_settings,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn assemble_chapter_with_progress(
        segments: &[Segment],
        clips_by_segment: &HashMap<String, Clip>,
        output_path: &Path,
        export_settings: &AudioExportSettings,
        mix_plan: Option<&AudioMixPlan>,
        meta: &AudioMetadata,
        thread_budget: Option<usize>,
        speaker_names: Option<&HashMap<String, String>>,
        subtitle_settings: Option<&SubtitleSettings>,
        on_progress: Option<ExportProgressHook>,
    ) -> Result<AssembleResult, AudioError> {
        let emit_progress = |phase: &'static str,
                             phase_label: &'static str,
                             percent: u8,
                             step_done: usize,
                             step_total: usize,
                             detail: String| {
            if let Some(cb) = &on_progress {
                cb(ExportProgress {
                    phase,
                    phase_label,
                    percent: percent.min(100),
                    step_done,
                    step_total,
                    detail,
                });
            }
        };

        let default_plan = AudioMixPlan {
            bgm_volume_db: export_settings.bgm_default_volume_db,
            fade_in_sec: export_settings.bgm_fade_in_sec,
            fade_out_sec: export_settings.bgm_fade_out_sec,
            tail_hold_sec: export_settings.bgm_tail_hold_sec,
            enable_auto_ducking: export_settings.bgm_enable_ducking,
            ..Default::default()
        };
        let plan = mix_plan.unwrap_or(&default_plan);

        // 1. 构建章节时间轴（片段组 + 停顿）
        let mut timeline: Vec<TimelineItem> = Vec::new();
        let mut unique_clips: Vec<PathBuf> = Vec::new();
        let mut seen_clips: HashSet<PathBuf> = HashSet::new();

        if export_settings.pause_chapter_head_ms > 0 {
            timeline.push(TimelineItem::SilenceMs(
                export_settings.pause_chapter_head_ms.max(50) as u32,
            ));
        }

        let mut active_merged_leader = String::new();
        for (idx, seg) in segments.iter().enumerate() {
            if let Some(clip) = clips_by_segment.get(&seg.id) {
                if clip.status == ClipStatus::Done && !clip.file_path.is_empty() {
                    let src = PathBuf::from(&clip.file_path);
                    if src.is_file() && fs::metadata(&src).map(|m| m.len() > 0).unwrap_or(false) {
                        timeline.push(TimelineItem::ClipGroup {
                            clip_path: src.clone(),
                            segment_indices: vec![idx],
                        });
                        if seen_clips.insert(src.clone()) {
                            unique_clips.push(src);
                        }
                        active_merged_leader = clip.id.clone();
                    }
                } else if clip.status == ClipStatus::Skipped
                    && clip.cache_key.starts_with("merged:")
                {
                    // 连续合并从属句：归属到当前 Leader ClipGroup，便于精确加权时间轴切分
                    if let Some(TimelineItem::ClipGroup {
                        segment_indices, ..
                    }) = timeline.last_mut()
                    {
                        segment_indices.push(idx);
                    }
                } else {
                    active_merged_leader.clear();
                }
            } else {
                active_merged_leader.clear();
            }

            let mut next_is_same_group = false;
            if !active_merged_leader.is_empty() && idx + 1 < segments.len()
                && let Some(next_clip) = clips_by_segment.get(&segments[idx + 1].id)
                    && next_clip.status == ClipStatus::Skipped
                        && next_clip.cache_key == format!("merged:{active_merged_leader}")
                    {
                        next_is_same_group = true;
                    }

            let next_seg = segments.get(idx + 1);
            let eff_pause = resolve_effective_pause_ms(seg, next_seg, export_settings);
            if eff_pause > 0 && !next_is_same_group {
                timeline.push(TimelineItem::SilenceMs(eff_pause as u32));
            }
            if !next_is_same_group {
                active_merged_leader.clear();
            }
        }

        if export_settings.pause_chapter_tail_ms > 0 {
            timeline.push(TimelineItem::SilenceMs(
                export_settings.pause_chapter_tail_ms.max(50) as u32,
            ));
        }

        if unique_clips.is_empty() {
            return Err(AudioError::Message("本章没有任何可拼接的音频片段。".to_string()));
        }

        // 按母带预设解析生效开关
        let (trim_silence, level_loudness, apply_r128, eff_bitrate) =
            match export_settings.mastering_preset {
                MasteringPreset::Broadcast => (
                    export_settings.trim_clip_silence,
                    export_settings.level_clip_loudness,
                    export_settings.normalize_loudness,
                    export_settings.mp3_bitrate_kbps.max(192),
                ),
                MasteringPreset::Audiophile => (
                    export_settings.trim_clip_silence,
                    export_settings.level_clip_loudness,
                    true,
                    export_settings.mp3_bitrate_kbps.max(320),
                ),
                MasteringPreset::FastPassThrough => (
                    false,
                    false,
                    false,
                    export_settings.mp3_bitrate_kbps.max(128),
                ),
            };
        let fade_ms = export_settings.smooth_fade_ms;

        // 为每个唯一音频文件聚合关联片段的最高优先级动态保护预设（保护叫喊冲击力与呻吟/耳语气声）
        let mut clip_profiles: HashMap<PathBuf, ClipDspProfile> = HashMap::new();
        for item in &timeline {
            if let TimelineItem::ClipGroup {
                clip_path,
                segment_indices,
            } = item
            {
                let mut profile = clip_profiles
                    .get(clip_path)
                    .copied()
                    .unwrap_or(ClipDspProfile::Normal);
                for &seg_idx in segment_indices {
                    if let Some(seg) = segments.get(seg_idx) {
                        profile = profile.merge_priority(dsp_profile_for_segment(seg));
                    }
                }
                clip_profiles.insert(clip_path.clone(), profile);
            }
        }

        // 2. 多核并发解码、高精度重采样、按发声类型自适应气口裁剪与片段级 RMS 温和均衡
        let total_clips = unique_clips.len();
        emit_progress(
            "decoding",
            "解码预处理",
            1,
            0,
            total_clips,
            format!("解码预处理 0/{total_clips} 片段"),
        );
        let decoded_counter = AtomicUsize::new(0);
        let decode_stride = (total_clips / 25).max(1);
        let workers = thread_budget
            .unwrap_or_else(|| resolve_worker_threads(export_settings.ffmpeg_max_threads))
            .max(1);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .map_err(|e| AudioError::Message(format!("构建音频并发线程池失败：{e}")))?;

        let decoded_pairs: Vec<Result<(PathBuf, AudioBufferF32), AudioError>> = pool.install(|| {
            unique_clips
                .par_iter()
                .map(|path| {
                    let profile = clip_profiles
                        .get(path)
                        .copied()
                        .unwrap_or(ClipDspProfile::Normal);
                    let raw = decode_audio_to_f32_stereo(path)?;
                    let mut buf = resample_stereo(raw, TARGET_SAMPLE_RATE)?;
                    trim_silence_and_fade_with_profile(&mut buf, trim_silence, fade_ms, profile);
                    if level_loudness {
                        level_clip_rms_with_profile(&mut buf, profile);
                    }
                    let done = decoded_counter.fetch_add(1, Ordering::Relaxed) + 1;
                    if done == 1 || done == total_clips || done.is_multiple_of(decode_stride) {
                        let pct = 1 + ((done * 34) / total_clips.max(1)).min(34) as u8;
                        emit_progress(
                            "decoding",
                            "解码预处理",
                            pct,
                            done,
                            total_clips,
                            format!("解码预处理 {done}/{total_clips} 片段"),
                        );
                    }
                    Ok((path.clone(), buf))
                })
                .collect()
        });

        let mut clip_buffers: HashMap<PathBuf, AudioBufferF32> = HashMap::new();
        for res in decoded_pairs {
            let (path, buf) = res?;
            clip_buffers.insert(path, buf);
        }

        // 3. 精确样本级拼接人声轨 + 采样级时间轴记录
        emit_progress(
            "splicing",
            "时间轴拼接",
            36,
            0,
            total_clips,
            format!("拼接 {total_clips} 段人声与语义停顿..."),
        );
        let mut total_samples_est = 0usize;
        for item in &timeline {
            match item {
                TimelineItem::ClipGroup { clip_path, .. } => {
                    if let Some(b) = clip_buffers.get(clip_path) {
                        total_samples_est += b.samples.len();
                    }
                }
                TimelineItem::SilenceMs(ms) => {
                    let frames = ((TARGET_SAMPLE_RATE as f64 * (*ms as f64)) / 1000.0).round() as usize;
                    total_samples_est += frames * 2;
                }
            }
        }

        let empty_names = HashMap::new();
        let names_map = speaker_names.unwrap_or(&empty_names);
        let mut voice_samples = Vec::with_capacity(total_samples_est);
        let mut cursor_frames: u64 = 0;
        let mut timeline_entries: Vec<TimelineEntry> = Vec::new();

        for item in &timeline {
            match item {
                TimelineItem::ClipGroup {
                    clip_path,
                    segment_indices,
                } => {
                    if let Some(b) = clip_buffers.get(clip_path) {
                        let start_ms =
                            ((cursor_frames as f64) * 1000.0 / (TARGET_SAMPLE_RATE as f64)).round()
                                as u64;
                        let frames = (b.samples.len() / 2) as u64;
                        voice_samples.extend_from_slice(&b.samples);
                        cursor_frames += frames;
                        let end_ms =
                            ((cursor_frames as f64) * 1000.0 / (TARGET_SAMPLE_RATE as f64)).round()
                                as u64;
                        let group_segs: Vec<&Segment> = segment_indices
                            .iter()
                            .filter_map(|&i| segments.get(i))
                            .collect();
                        let mut allocated =
                            allocate_clip_group_timings(&group_segs, start_ms, end_ms, names_map);
                        timeline_entries.append(&mut allocated);
                    }
                }
                TimelineItem::SilenceMs(ms) => {
                    let frames =
                        ((TARGET_SAMPLE_RATE as f64 * (*ms as f64)) / 1000.0).round() as usize;
                    voice_samples.resize(voice_samples.len() + frames * 2, 0.0);
                    cursor_frames += frames as u64;
                }
            }
        }
        clip_buffers.clear();

        let mut master_buf = AudioBufferF32 {
            sample_rate: TARGET_SAMPLE_RATE,
            channels: 2,
            samples: voice_samples,
        };

        // 4. 可选 BGM 混音（含自动闪避 Sidechain Ducking）
        let use_bgm = plan.bgm_mode == BgmMode::Fixed
            && plan
                .fixed_bgm_path
                .as_ref()
                .is_some_and(|p| p.is_file());

        if use_bgm {
            emit_progress(
                "bgm_mixing",
                "BGM 混音",
                44,
                0,
                2,
                "解码并重采样背景音乐...".to_string(),
            );
            let bgm_path = plan.fixed_bgm_path.as_ref().unwrap();
            let raw_bgm = decode_audio_to_f32_stereo(bgm_path)?;
            let resampled_bgm = resample_stereo(raw_bgm, TARGET_SAMPLE_RATE)?;
            emit_progress(
                "bgm_mixing",
                "BGM 混音",
                48,
                1,
                2,
                if plan.enable_auto_ducking {
                    "执行 BGM 混音与侧链自动闪避...".to_string()
                } else {
                    "执行 BGM 淡入淡出混音...".to_string()
                },
            );
            mix_bgm_with_ducking_in_place(
                &mut master_buf,
                &resampled_bgm,
                plan.bgm_volume_db,
                plan.fade_in_sec,
                plan.fade_out_sec,
                plan.tail_hold_sec,
                plan.enable_auto_ducking,
            );
            emit_progress(
                "bgm_mixing",
                "BGM 混音",
                52,
                2,
                2,
                "BGM 混音完成".to_string(),
            );
        } else {
            emit_progress(
                "splicing",
                "时间轴拼接",
                52,
                total_clips,
                total_clips,
                "人声轨拼接完成".to_string(),
            );
        }

        // 5. 广播级真双遍 EBU R128 母带归一（-16.0 LUFS / -1.5 dBTP 真峰值限幅）
        let r128_cb = |sub_pct: u8, msg: &str| {
            let mapped = 52 + ((sub_pct as u32 * 18) / 100).min(18) as u8;
            emit_progress(
                "mastering",
                "R128 母带",
                mapped,
                sub_pct as usize,
                100,
                msg.to_string(),
            );
        };
        let (final_lufs, final_tp_db) =
            master_ebu_r128_two_pass_with_progress(&mut master_buf, -16.0, -1.5, apply_r128, Some(&r128_cb))?;

        // 6. 生成单屏字幕条目
        let default_sub = SubtitleSettings::default();
        let eff_sub = subtitle_settings.unwrap_or(&default_sub);
        let subtitle_cues = build_subtitle_cues(&timeline_entries, eff_sub);

        // 7. 编码输出（高品质 LAME MP3 或 TPDF 抖动 WAV；MP3 将 ID3 与歌词合并一次写入）
        let duration_sec = master_buf.duration_sec();
        let duration_ms = (duration_sec * 1000.0).round().max(0.0) as u64;
        let total_audio_secs = duration_sec.round().max(1.0) as usize;
        let fmt = export_settings.format.to_ascii_lowercase();
        let sr = master_buf.sample_rate.max(1) as f64;
        match fmt.as_str() {
            "wav" => {
                emit_progress(
                    "encoding",
                    "WAV 编码",
                    70,
                    0,
                    total_audio_secs,
                    format!("编码 WAV 0s / {total_audio_secs}s"),
                );
                let enc_cb = |done_frames: usize, total_frames: usize| {
                    let pct = 70 + ((done_frames as u64 * 26) / total_frames.max(1) as u64).min(26) as u8;
                    let done_s = (done_frames as f64 / sr).round() as usize;
                    emit_progress(
                        "encoding",
                        "WAV 编码",
                        pct,
                        done_s.min(total_audio_secs),
                        total_audio_secs,
                        format!("编码 WAV {}s / {total_audio_secs}s", done_s.min(total_audio_secs)),
                    );
                };
                encode_wav_with_progress(&master_buf, output_path, Some(&enc_cb))?;
            }
            _ => {
                emit_progress(
                    "encoding",
                    "MP3 编码",
                    70,
                    0,
                    total_audio_secs,
                    format!("编码 MP3 0s / {total_audio_secs}s ({eff_bitrate}kbps)"),
                );
                let enc_cb = |done_frames: usize, total_frames: usize| {
                    let pct = 70 + ((done_frames as u64 * 26) / total_frames.max(1) as u64).min(26) as u8;
                    let done_s = (done_frames as f64 / sr).round() as usize;
                    emit_progress(
                        "encoding",
                        "MP3 编码",
                        pct,
                        done_s.min(total_audio_secs),
                        total_audio_secs,
                        format!(
                            "编码 MP3 {}s / {total_audio_secs}s ({eff_bitrate}kbps)",
                            done_s.min(total_audio_secs)
                        ),
                    );
                };
                let embed_cues = if subtitle_settings.is_some_and(|s| s.embed_mp3_lyrics) {
                    Some(subtitle_cues.as_slice())
                } else {
                    None
                };
                encode_mp3_with_lyrics_progress(
                    &master_buf,
                    output_path,
                    eff_bitrate,
                    Some(meta),
                    embed_cues,
                    Some(&enc_cb),
                )?;
            }
        }

        // 8. 伴随音频同步落盘 .srt / .lrc
        let mut srt_path = None;
        let mut lrc_path = None;
        if let Some(sub_cfg) = subtitle_settings {
            if (sub_cfg.export_srt || sub_cfg.export_lrc) && !subtitle_cues.is_empty() {
                emit_progress(
                    "finalizing",
                    "写入字幕",
                    98,
                    1,
                    1,
                    "导出 .srt / .lrc 精准时间轴字幕...".to_string(),
                );
            }
            if sub_cfg.export_srt && !subtitle_cues.is_empty() {
                let p = output_path.with_extension("srt");
                write_srt_file(&subtitle_cues, &p)?;
                srt_path = Some(p);
            }
            if sub_cfg.export_lrc && !subtitle_cues.is_empty() {
                let p = output_path.with_extension("lrc");
                write_lrc_file(&subtitle_cues, meta, &p)?;
                lrc_path = Some(p);
            }
        }

        emit_progress(
            "done",
            "导出完成",
            100,
            total_audio_secs,
            total_audio_secs,
            format!("完成 · {:.1} LUFS · {:.1} dBTP", final_lufs, final_tp_db),
        );

        Ok(AssembleResult {
            output_path: output_path.to_path_buf(),
            duration_sec,
            duration_ms,
            integrated_lufs: final_lufs,
            true_peak_dbtp: final_tp_db,
            timeline_entries,
            subtitle_cues,
            srt_path,
            lrc_path,
        })
    }
}

/// 将已合并完成的章节音频批量导出到目标目录，默认形成「项目 / 章节 / 音频」三级结构。
pub fn batch_export_chapters_structured(
    book_title: &str,
    chapters: &[Chapter],
    destination_root: &Path,
    nested_chapter_dirs: bool,
    include_text_file: bool,
) -> Result<(PathBuf, Vec<PathBuf>), AudioError> {
    let project_dir = destination_root.join(sanitize_filename(book_title, 80));
    fs::create_dir_all(&project_dir)?;
    let mut exported = Vec::new();

    for ch in chapters {
        if ch.export_path.is_empty() {
            continue;
        }
        let src = Path::new(&ch.export_path);
        if !src.is_file() {
            continue;
        }
        let folder_name = sanitize_filename(&format!("{:03}_{}", ch.chapter_index, ch.title), 80);
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_else(|| ".mp3".to_string());
        let audio_filename = format!("{folder_name}{ext}");

        let target_dir = if nested_chapter_dirs {
            let d = project_dir.join(&folder_name);
            fs::create_dir_all(&d)?;
            d
        } else {
            project_dir.clone()
        };

        let dst = target_dir.join(&audio_filename);
        fs::copy(src, &dst)?;
        exported.push(dst);

        // 若同目录存在同名字幕文件（.srt / .lrc），一并随音频导出
        for sub_ext in ["srt", "lrc"] {
            let explicit_path = if sub_ext == "srt" {
                &ch.subtitle_srt_path
            } else {
                &ch.subtitle_lrc_path
            };
            let sub_src = if !explicit_path.is_empty() && Path::new(explicit_path).is_file() {
                PathBuf::from(explicit_path)
            } else {
                src.with_extension(sub_ext)
            };
            if sub_src.is_file() {
                let sub_dst = target_dir.join(format!("{folder_name}.{sub_ext}"));
                let _ = fs::copy(&sub_src, &sub_dst);
            }
        }

        if include_text_file {
            let text_body = if !ch.clean_text.is_empty() {
                &ch.clean_text
            } else {
                &ch.raw_text
            };
            if !text_body.is_empty() {
                let txt_dst = target_dir.join(format!("{folder_name}.txt"));
                fs::write(txt_dst, format!("{}\n\n{text_body}", ch.title))?;
            }
        }
    }

    Ok((project_dir, exported))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_pause_respects_dynamic_model_values() {
        let cfg = AudioExportSettings {
            pause_sentence_ms: 250,
            pause_speaker_switch_ms: 350,
            pause_paragraph_ms: 600,
            pause_scene_break_ms: 1500,
            ..Default::default()
        };
        let seg_tight = Segment {
            id: "c1-p001-s01".to_string(),
            seg_type: SegmentType::Dialogue,
            speaker_id: "char_a".to_string(),
            raw_text: "闭嘴！".to_string(),
            pause_after_ms: 110,
            ..Default::default()
        };
        let next_para = Segment {
            id: "c1-p002-s01".to_string(),
            seg_type: SegmentType::Dialogue,
            speaker_id: "char_b".to_string(),
            raw_text: "你敢再说一遍？".to_string(),
            pause_after_ms: 820,
            ..Default::default()
        };
        // 即使跨段且换人，也应保留模型给出的 110ms 紧促抢话，而不是强行拉高到 600ms
        assert_eq!(resolve_effective_pause_ms(&seg_tight, Some(&next_para), &cfg), 110);
        // 长留白同样精确保留
        assert_eq!(resolve_effective_pause_ms(&next_para, None, &cfg), 820);
        // 0ms 紧贴衔接不被覆盖
        let mut seg_zero = seg_tight.clone();
        seg_zero.pause_after_ms = 0;
        assert_eq!(resolve_effective_pause_ms(&seg_zero, Some(&next_para), &cfg), 0);
    }
}

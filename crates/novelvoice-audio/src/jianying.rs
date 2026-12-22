//! 剪映专业版草稿（Jianying Pro Draft）纯 Rust 导出器：
//! 生成 `draft_content.json`、`draft_meta_info.json`、`draft_agency_config.json` 与内聚 `media/` 媒体目录，
//! 自动排好图片轨（video）、母带音频轨（audio）与字幕轨（text），微秒级精准对齐且对缺失镜头无缝延展防黑屏。

use novelvoice_domain::{Book, Chapter, ChapterTimeline, ShotStatus, StoryboardShot, SubtitleSettings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::decode::AudioError;
use crate::engine::sanitize_filename;
use crate::export_bundle::canvas_dimensions_for_aspect_ratio;
use crate::subtitle::{align_shots_to_timeline, build_subtitle_cues, write_srt_file};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JianyingDraftExportResult {
    pub chapter_id: String,
    pub draft_dir: PathBuf,
    pub draft_name: String,
    pub duration_ms: u64,
    pub image_clips_count: usize,
    pub subtitle_clips_count: usize,
    pub missing_shot_ids: Vec<String>,
}

fn new_jy_id() -> String {
    Uuid::new_v4().to_string().to_uppercase()
}

fn normalize_draft_media_path(p: &Path) -> String {
    let raw = p.to_string_lossy().to_string();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.to_string()
    } else {
        raw
    }
}

/// 为单个章节导出可直接复制到剪映 `Drafts` 目录打开的草稿文件夹。
pub fn export_chapter_jianying_draft(
    book: &Book,
    chapter: &Chapter,
    timeline: Option<&ChapterTimeline>,
    shots: &[StoryboardShot],
    subtitle_settings: &SubtitleSettings,
    destination_root: &Path,
) -> Result<JianyingDraftExportResult, AudioError> {
    let draft_name = sanitize_filename(
        &format!(
            "{}_{:03}_{}_剪映草稿",
            book.title, chapter.chapter_index, chapter.title
        ),
        90,
    );
    let draft_dir = destination_root.join(&draft_name);
    let media_dir = draft_dir.join("media");
    let images_dir = media_dir.join("images");
    fs::create_dir_all(&images_dir)?;

    let (canvas_w, canvas_h) = canvas_dimensions_for_aspect_ratio(&book.aspect_ratio);
    let now_us = chrono::Utc::now().timestamp_micros();

    // 1. 拷贝母带音频
    let mut audio_materials: Vec<Value> = Vec::new();
    let mut audio_segments: Vec<Value> = Vec::new();
    let mut duration_ms = timeline.map(|t| t.duration_ms).unwrap_or(0);

    if !chapter.export_path.is_empty() && Path::new(&chapter.export_path).is_file() {
        let src = Path::new(&chapter.export_path);
        let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("mp3");
        let dst = media_dir.join(format!("audio.{ext}"));
        fs::copy(src, &dst)?;
        if duration_ms == 0 {
            let sec = crate::decode::probe_duration_fast(&dst);
            duration_ms = (sec * 1000.0).round().max(1000.0) as u64;
        }
        let duration_us = duration_ms * 1000;
        let audio_mat_id = new_jy_id();
        audio_materials.push(json!({
            "id": audio_mat_id,
            "type": "extract_music",
            "name": format!("{:03}_{}.{ext}", chapter.chapter_index, chapter.title),
            "path": normalize_draft_media_path(&dst),
            "duration": duration_us,
            "category_name": "local",
            "check_flag": 1,
            "local_material_id": "",
        }));
        audio_segments.push(json!({
            "id": new_jy_id(),
            "material_id": audio_mat_id,
            "target_timerange": { "start": 0, "duration": duration_us },
            "source_timerange": { "start": 0, "duration": duration_us },
            "speed": 1.0,
            "volume": 1.0,
            "extra_material_refs": [],
            "render_index": 0,
            "visible": true,
        }));
    }

    // 2. 构建图片轨（对齐时间轴，对缺失镜头自动无缝延展防黑屏）
    let mut aligned_shots = shots.to_vec();
    if let Some(tl) = timeline {
        align_shots_to_timeline(&mut aligned_shots, &tl.entries, duration_ms);
    }

    let mut missing_shot_ids: Vec<String> = Vec::new();
    struct ResolvedShotClip {
        shot_id: String,
        start_ms: u64,
        end_ms: u64,
        local_path: Option<PathBuf>,
    }

    let mut resolved: Vec<ResolvedShotClip> = Vec::with_capacity(aligned_shots.len());
    for (idx, shot) in aligned_shots.iter().enumerate() {
        let local_path = if shot.status == ShotStatus::Done && !shot.image_path.is_empty() {
            let src = Path::new(&shot.image_path);
            if src.is_file() {
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("png");
                let dst = images_dir.join(format!("shot_{:04}.{ext}", idx + 1));
                fs::copy(src, &dst)?;
                Some(dst)
            } else {
                missing_shot_ids.push(shot.id.clone());
                None
            }
        } else {
            missing_shot_ids.push(shot.id.clone());
            None
        };
        resolved.push(ResolvedShotClip {
            shot_id: shot.id.clone(),
            start_ms: shot.start_ms,
            end_ms: shot.end_ms,
            local_path,
        });
    }

    // 合并缺失区间：若某镜缺图则向前延展上一张有效图；若开头缺图则借用首张有效图
    let first_valid_path = resolved
        .iter()
        .find_map(|r| r.local_path.clone());
    let mut merged_clips: Vec<(u64, u64, PathBuf, String)> = Vec::new();
    for item in resolved {
        if let Some(p) = item.local_path {
            merged_clips.push((item.start_ms, item.end_ms, p, item.shot_id));
        } else if let Some(last) = merged_clips.last_mut() {
            last.1 = last.1.max(item.end_ms);
        } else if let Some(ref fv) = first_valid_path {
            merged_clips.push((item.start_ms, item.end_ms, fv.clone(), item.shot_id));
        }
    }

    // 确保末镜覆盖到全章时长
    if let Some(last) = merged_clips.last_mut()
        && duration_ms > last.1 {
            last.1 = duration_ms;
        }
    if duration_ms == 0 {
        duration_ms = merged_clips.last().map(|c| c.1).unwrap_or(0);
    }

    let mut video_materials: Vec<Value> = Vec::new();
    let mut video_segments: Vec<Value> = Vec::new();
    let mut cover_path_str = String::new();

    let mut prev_video_end_ms: u64 = 0;
    for (start_ms, end_ms, img_path, shot_id) in &merged_clips {
        let adj_start = (*start_ms).max(prev_video_end_ms);
        let clip_dur_ms = end_ms.saturating_sub(adj_start).max(100);
        prev_video_end_ms = adj_start + clip_dur_ms;
        let start_us = adj_start * 1000;
        let dur_us = clip_dur_ms * 1000;
        let mat_id = new_jy_id();
        let path_str = normalize_draft_media_path(img_path);
        if cover_path_str.is_empty() {
            cover_path_str = path_str.clone();
        }
        video_materials.push(json!({
            "id": mat_id,
            "type": "photo",
            "material_name": shot_id,
            "path": path_str,
            "duration": dur_us,
            "width": canvas_w,
            "height": canvas_h,
            "category_name": "local",
            "check_flag": 62978047,
            "crop": {
                "lower_left_x": 0.0, "lower_left_y": 1.0,
                "lower_right_x": 1.0, "lower_right_y": 1.0,
                "upper_left_x": 0.0, "upper_left_y": 0.0,
                "upper_right_x": 1.0, "upper_right_y": 0.0
            },
            "crop_ratio": "free",
            "crop_scale": 1.0
        }));
        video_segments.push(json!({
            "id": new_jy_id(),
            "material_id": mat_id,
            "target_timerange": { "start": start_us, "duration": dur_us },
            "source_timerange": { "start": 0, "duration": dur_us },
            "clip": {
                "alpha": 1.0,
                "flip": { "horizontal": false, "vertical": false },
                "rotation": 0.0,
                "scale": { "x": 1.0, "y": 1.0 },
                "transform": { "x": 0.0, "y": 0.0 }
            },
            "speed": 1.0,
            "volume": 0.0,
            "extra_material_refs": [],
            "render_index": 0,
            "visible": true,
            "enable_adjust": true
        }));
    }

    // 3. 构建字幕轨（同步输出 media/subtitles.srt 备用）
    let cues = if let Some(tl) = timeline {
        if !tl.cues.is_empty() {
            tl.cues.clone()
        } else {
            build_subtitle_cues(&tl.entries, subtitle_settings)
        }
    } else {
        Vec::new()
    };

    if !cues.is_empty() {
        let _ = write_srt_file(&cues, &media_dir.join("subtitles.srt"));
    }

    let mut text_materials: Vec<Value> = Vec::new();
    let mut text_segments: Vec<Value> = Vec::new();
    let mut prev_cue_end_ms: u64 = 0;
    for cue in &cues {
        let adj_start = cue.start_ms.max(prev_cue_end_ms);
        let cue_dur_ms = cue.end_ms.saturating_sub(adj_start).max(100);
        prev_cue_end_ms = adj_start + cue_dur_ms;
        let start_us = adj_start * 1000;
        let dur_us = cue_dur_ms * 1000;
        let mat_id = new_jy_id();
        let text_len = cue.text.chars().count();
        let content_json = json!({
            "styles": [{
                "fill": {
                    "alpha": 1.0,
                    "content": {
                        "render_type": "solid",
                        "solid": { "alpha": 1.0, "color": [1.0, 1.0, 1.0] }
                    }
                },
                "strokes": [{
                    "content": {
                        "solid": { "alpha": 1.0, "color": [0.0, 0.0, 0.0] }
                    },
                    "width": 0.08
                }],
                "size": 7.0,
                "range": [0, text_len]
            }],
            "text": cue.text
        });
        text_materials.push(json!({
            "id": mat_id,
            "type": "subtitle",
            "content": content_json.to_string(),
            "alignment": 1,
            "font_size": 7.0,
            "text_color": "#FFFFFF",
            "border_color": "#000000",
            "border_width": 0.08,
            "global_alpha": 1.0,
            "add_type": 2
        }));
        text_segments.push(json!({
            "id": new_jy_id(),
            "material_id": mat_id,
            "target_timerange": { "start": start_us, "duration": dur_us },
            "clip": {
                "alpha": 1.0,
                "flip": { "horizontal": false, "vertical": false },
                "rotation": 0.0,
                "scale": { "x": 1.0, "y": 1.0 },
                "transform": { "x": 0.0, "y": -0.78 }
            },
            "extra_material_refs": [],
            "render_index": 14000,
            "visible": true
        }));
    }

    let mut tracks: Vec<Value> = Vec::new();
    if !video_segments.is_empty() {
        tracks.push(json!({
            "id": new_jy_id(),
            "type": "video",
            "flag": 0,
            "attribute": 0,
            "segments": video_segments
        }));
    }
    if !audio_segments.is_empty() {
        tracks.push(json!({
            "id": new_jy_id(),
            "type": "audio",
            "flag": 0,
            "attribute": 0,
            "segments": audio_segments
        }));
    }
    if !text_segments.is_empty() {
        tracks.push(json!({
            "id": new_jy_id(),
            "type": "text",
            "flag": 0,
            "attribute": 0,
            "segments": text_segments
        }));
    }

    let draft_id = new_jy_id();
    let total_duration_us = duration_ms * 1000;

    let draft_content = json!({
        "id": draft_id,
        "version": 360000,
        "new_version": "110.0.0",
        "fps": 30.0,
        "duration": total_duration_us,
        "canvas_config": {
            "width": canvas_w,
            "height": canvas_h,
            "ratio": book.aspect_ratio
        },
        "platform": {
            "app_id": 3704,
            "app_source": "lv",
            "app_version": "5.9.0",
            "os": "windows"
        },
        "materials": {
            "videos": video_materials,
            "audios": audio_materials,
            "texts": text_materials,
            "speeds": [],
            "sound_channel_mappings": [],
            "canvases": []
        },
        "tracks": tracks,
        "keyframes": {
            "adjusts": [], "audios": [], "effects": [], "filters": [],
            "handwrites": [], "stickers": [], "texts": [], "videos": []
        }
    });

    let draft_meta = json!({
        "draft_id": draft_id,
        "draft_name": draft_name,
        "draft_fold_path": normalize_draft_media_path(&draft_dir),
        "draft_root_path": normalize_draft_media_path(destination_root),
        "draft_cover": cover_path_str,
        "tm_draft_create": now_us,
        "tm_draft_modified": now_us,
        "tm_duration": total_duration_us,
        "draft_materials": [],
        "draft_is_invisible": false,
        "draft_removable_storage_device": ""
    });

    let draft_content_json = serde_json::to_string_pretty(&draft_content)
        .map_err(|e| AudioError::Message(format!("序列化 draft_content.json 失败：{e}")))?;
    let draft_meta_json = serde_json::to_string_pretty(&draft_meta)
        .map_err(|e| AudioError::Message(format!("序列化 draft_meta_info.json 失败：{e}")))?;

    for (name, content) in [
        ("draft_content.json", draft_content_json.as_str()),
        ("draft_meta_info.json", draft_meta_json.as_str()),
        ("draft_agency_config.json", "{}"),
    ] {
        let dst = draft_dir.join(name);
        let tmp = novelvoice_infra::unique_temp_path(&dst, "json");
        fs::write(&tmp, content.as_bytes())?;
        novelvoice_infra::replace_file_atomic(&tmp, &dst)?;
    }

    Ok(JianyingDraftExportResult {
        chapter_id: chapter.id.clone(),
        draft_dir,
        draft_name,
        duration_ms,
        image_clips_count: video_segments.len(),
        subtitle_clips_count: text_segments.len(),
        missing_shot_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use novelvoice_domain::{SubtitleCue, TimelineEntry};

    #[test]
    fn exports_jianying_draft_with_three_aligned_tracks_and_gapless_missing_shot_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_audio = tmp.path().join("ch1.mp3");
        let fake_img1 = tmp.path().join("shot1.png");
        fs::write(&fake_audio, b"fake_mp3_data").unwrap();
        fs::write(&fake_img1, b"fake_png_data").unwrap();

        let book = Book {
            id: "prj_1".into(),
            title: "测试小说".into(),
            author: "作者".into(),
            aspect_ratio: "9:16".into(),
            ..Default::default()
        };
        let chapter = Chapter {
            id: "c001".into(),
            chapter_index: 1,
            title: "第一章".into(),
            export_path: fake_audio.to_string_lossy().to_string(),
            ..Default::default()
        };
        let timeline = ChapterTimeline {
            chapter_id: "c001".into(),
            duration_ms: 10_000,
            entries: vec![
                TimelineEntry {
                    segment_id: "s1".into(),
                    start_ms: 500,
                    end_ms: 4000,
                    raw_text: "第一句。".into(),
                    ..Default::default()
                },
                TimelineEntry {
                    segment_id: "s2".into(),
                    start_ms: 4500,
                    end_ms: 9500,
                    raw_text: "第二句。".into(),
                    ..Default::default()
                },
            ],
            cues: vec![
                SubtitleCue {
                    index: 1,
                    segment_id: "s1".into(),
                    start_ms: 500,
                    end_ms: 4000,
                    text: "第一句。".into(),
                    ..Default::default()
                },
                SubtitleCue {
                    index: 2,
                    segment_id: "s2".into(),
                    start_ms: 4500,
                    end_ms: 9500,
                    text: "第二句。".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        // 第一镜成功，第二镜失败 -> 应自动把第一镜延展至全章 10_000ms，无黑屏
        let shots = vec![
            StoryboardShot {
                id: "shot_1".into(),
                chapter_id: "c001".into(),
                shot_index: 0,
                segment_ids: vec!["s1".into()],
                image_path: fake_img1.to_string_lossy().to_string(),
                status: ShotStatus::Done,
                ..Default::default()
            },
            StoryboardShot {
                id: "shot_2".into(),
                chapter_id: "c001".into(),
                shot_index: 1,
                segment_ids: vec!["s2".into()],
                status: ShotStatus::Failed,
                error_message: "safety blocked".into(),
                ..Default::default()
            },
        ];

        let out_root = tmp.path().join("drafts");
        let res = export_chapter_jianying_draft(
            &book,
            &chapter,
            Some(&timeline),
            &shots,
            &SubtitleSettings::default(),
            &out_root,
        )
        .unwrap();

        assert_eq!(res.image_clips_count, 1);
        assert_eq!(res.subtitle_clips_count, 2);
        assert_eq!(res.missing_shot_ids, vec!["shot_2".to_string()]);
        assert!(res.draft_dir.join("draft_content.json").is_file());
        assert!(res.draft_dir.join("draft_meta_info.json").is_file());
        assert!(res.draft_dir.join("media/subtitles.srt").is_file());

        let content: Value =
            serde_json::from_str(&fs::read_to_string(res.draft_dir.join("draft_content.json")).unwrap())
                .unwrap();
        assert_eq!(content["canvas_config"]["width"], 1080);
        assert_eq!(content["canvas_config"]["height"], 1920);
        assert_eq!(content["duration"], 10_000_000);
        // 验证图片轨无缝覆盖 0 -> 10_000_000us
        let v_seg = &content["tracks"][0]["segments"][0];
        assert_eq!(v_seg["target_timerange"]["start"], 0);
        assert_eq!(v_seg["target_timerange"]["duration"], 10_000_000);
    }
}

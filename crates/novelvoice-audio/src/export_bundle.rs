//! 结构化章节素材包导出器（音频 + .srt/.lrc + 分镜图片序列 + 标准 timeline.json）。

use novelvoice_domain::{Book, Chapter, ChapterTimeline, ShotStatus, StoryboardShot, SubtitleSettings};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

use crate::decode::AudioError;
use crate::encode::AudioMetadata;
use crate::engine::sanitize_filename;
use crate::subtitle::{align_shots_to_timeline, build_subtitle_cues, write_lrc_file, write_srt_file};

pub fn canvas_dimensions_for_aspect_ratio(aspect_ratio: &str) -> (u32, u32) {
    match aspect_ratio.trim() {
        "9:16" => (1080, 1920),
        "4:3" => (1440, 1080),
        "3:4" => (1080, 1440),
        "1:1" => (1080, 1080),
        _ => (1920, 1080),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BundleExportOptions {
    pub include_srt: bool,
    pub include_lrc: bool,
    pub include_text_file: bool,
    pub include_images: bool,
    pub include_timeline_json: bool,
}

impl Default for BundleExportOptions {
    fn default() -> Self {
        Self {
            include_srt: true,
            include_lrc: false,
            include_text_file: true,
            include_images: true,
            include_timeline_json: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterBundleResult {
    pub chapter_id: String,
    pub output_dir: PathBuf,
    pub audio_path: Option<PathBuf>,
    pub srt_path: Option<PathBuf>,
    pub lrc_path: Option<PathBuf>,
    pub timeline_json_path: Option<PathBuf>,
    pub exported_images: usize,
    pub missing_shots: usize,
}

/// 导出单个章节的结构化图文素材包（含音频、字幕、图片序列与 `timeline.json`）。
pub fn export_chapter_bundle(
    book: &Book,
    chapter: &Chapter,
    timeline: Option<&ChapterTimeline>,
    shots: &[StoryboardShot],
    subtitle_settings: &SubtitleSettings,
    destination_root: &Path,
    options: &BundleExportOptions,
) -> Result<ChapterBundleResult, AudioError> {
    let book_dir = destination_root.join(sanitize_filename(&book.title, 80));
    let folder_name = sanitize_filename(&format!("{:03}_{}", chapter.chapter_index, chapter.title), 80);
    let chapter_dir = book_dir.join(&folder_name);
    fs::create_dir_all(&chapter_dir)?;

    let mut audio_dst_opt = None;
    let mut audio_file_name = String::new();
    if !chapter.export_path.is_empty() && Path::new(&chapter.export_path).is_file() {
        let src = Path::new(&chapter.export_path);
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp3");
        audio_file_name = format!("{folder_name}.{ext}");
        let dst = chapter_dir.join(&audio_file_name);
        fs::copy(src, &dst)?;
        audio_dst_opt = Some(dst);
    }

    let cues = if let Some(tl) = timeline {
        if !tl.cues.is_empty() {
            tl.cues.clone()
        } else {
            build_subtitle_cues(&tl.entries, subtitle_settings)
        }
    } else {
        Vec::new()
    };

    let meta = AudioMetadata {
        book_title: book.title.clone(),
        author: book.author.clone(),
        chapter_title: chapter.title.clone(),
        track_no: chapter.chapter_index.max(1) as u32,
    };

    let mut srt_dst_opt = None;
    let mut srt_file_name = String::new();
    if options.include_srt {
        srt_file_name = format!("{folder_name}.srt");
        let dst = chapter_dir.join(&srt_file_name);
        if !cues.is_empty() {
            write_srt_file(&cues, &dst)?;
            srt_dst_opt = Some(dst);
        } else if !chapter.subtitle_srt_path.is_empty()
            && Path::new(&chapter.subtitle_srt_path).is_file()
        {
            fs::copy(&chapter.subtitle_srt_path, &dst)?;
            srt_dst_opt = Some(dst);
        } else {
            srt_file_name.clear();
        }
    }

    let mut lrc_dst_opt = None;
    if options.include_lrc {
        let dst = chapter_dir.join(format!("{folder_name}.lrc"));
        if !cues.is_empty() {
            write_lrc_file(&cues, &meta, &dst)?;
            lrc_dst_opt = Some(dst);
        } else if !chapter.subtitle_lrc_path.is_empty()
            && Path::new(&chapter.subtitle_lrc_path).is_file()
        {
            fs::copy(&chapter.subtitle_lrc_path, &dst)?;
            lrc_dst_opt = Some(dst);
        }
    }

    if options.include_text_file {
        let body = if !chapter.clean_text.is_empty() {
            &chapter.clean_text
        } else {
            &chapter.raw_text
        };
        if !body.is_empty() {
            fs::write(
                chapter_dir.join(format!("{folder_name}.txt")),
                format!("{}\n\n{body}", chapter.title),
            )?;
        }
    }

    let duration_ms = timeline.map(|t| t.duration_ms).unwrap_or(0);
    let mut aligned_shots = shots.to_vec();
    if let Some(tl) = timeline {
        align_shots_to_timeline(&mut aligned_shots, &tl.entries, tl.duration_ms);
    }

    let mut exported_images = 0usize;
    let mut missing_shots = 0usize;
    let mut shot_manifest_items: Vec<Value> = Vec::with_capacity(aligned_shots.len());

    let images_dir = chapter_dir.join("images");
    if options.include_images && !aligned_shots.is_empty() {
        fs::create_dir_all(&images_dir)?;
    }

    for (idx, shot) in aligned_shots.iter().enumerate() {
        let mut rel_image = String::new();
        if options.include_images {
            if shot.status == ShotStatus::Done && !shot.image_path.is_empty() {
                let src = Path::new(&shot.image_path);
                if src.is_file() {
                    let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("png");
                    let fname = format!("shot_{:04}.{ext}", idx + 1);
                    let dst = images_dir.join(&fname);
                    fs::copy(src, &dst)?;
                    rel_image = format!("images/{fname}");
                    exported_images += 1;
                } else {
                    missing_shots += 1;
                }
            } else {
                missing_shots += 1;
            }
        }

        shot_manifest_items.push(json!({
            "shot_index": shot.shot_index,
            "shot_id": shot.id,
            "scene_id": shot.scene_id,
            "start_ms": shot.start_ms,
            "end_ms": shot.end_ms,
            "image_file": rel_image,
            "status": shot.status.as_str(),
            "location": shot.location,
            "time_weather": shot.time_weather,
            "shot_type": shot.shot_type,
            "character_ids": shot.character_ids,
            "segment_ids": shot.segment_ids,
            "visual_prompt": shot.visual_prompt,
            "error_message": shot.error_message,
        }));
    }

    let mut timeline_json_path = None;
    if options.include_timeline_json {
        let (canvas_w, canvas_h) = canvas_dimensions_for_aspect_ratio(&book.aspect_ratio);
        let manifest = json!({
            "schema_version": 1,
            "book": {
                "id": book.id,
                "title": book.title,
                "author": book.author,
                "aspect_ratio": book.aspect_ratio,
                "canvas_width": canvas_w,
                "canvas_height": canvas_h,
            },
            "chapter": {
                "id": chapter.id,
                "index": chapter.chapter_index,
                "title": chapter.title,
                "duration_ms": duration_ms,
                "audio_file": audio_file_name,
                "srt_file": srt_file_name,
            },
            "subtitles": cues,
            "shots": shot_manifest_items,
        });
        let dst = chapter_dir.join("timeline.json");
        let tmp = novelvoice_infra::unique_temp_path(&dst, "json");
        let json_text = serde_json::to_string_pretty(&manifest)
            .map_err(|e| AudioError::Message(format!("序列化 timeline.json 失败：{e}")))?;
        fs::write(&tmp, json_text.as_bytes())?;
        novelvoice_infra::replace_file_atomic(&tmp, &dst)?;
        timeline_json_path = Some(dst);
    }

    Ok(ChapterBundleResult {
        chapter_id: chapter.id.clone(),
        output_dir: chapter_dir,
        audio_path: audio_dst_opt,
        srt_path: srt_dst_opt,
        lrc_path: lrc_dst_opt,
        timeline_json_path,
        exported_images,
        missing_shots,
    })
}

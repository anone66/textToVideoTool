//! 纯 Rust 32-bit 浮点广播级音频处理与母带引擎。

pub mod decode;
pub mod dsp;
pub mod encode;
pub mod engine;
pub mod export_bundle;
pub mod jianying;
pub mod subtitle;

pub use decode::{AudioBufferF32, AudioError, decode_audio_to_f32_stereo, probe_duration_fast};
pub use dsp::{
    ClipDspProfile, TARGET_SAMPLE_RATE, dsp_profile_for_segment, level_clip_rms_in_place,
    level_clip_rms_with_profile, master_ebu_r128_two_pass, measure_loudness_lufs_and_true_peak,
    mix_bgm_with_ducking, resample_stereo, trim_silence_and_fade,
    trim_silence_and_fade_with_profile,
};
pub use encode::{AudioMetadata, encode_mp3, encode_wav, write_mp3_id3_tags, write_mp3_lyrics_tags};
pub use engine::{
    AssembleResult, AudioEngine, AudioMixPlan, ExportProgress, ExportProgressHook,
    batch_export_chapters_structured, default_export_concurrency, default_worker_threads,
    resolve_export_concurrency, resolve_worker_threads, sanitize_filename,
};
pub use export_bundle::{
    BundleExportOptions, ChapterBundleResult, canvas_dimensions_for_aspect_ratio,
    export_chapter_bundle,
};
pub use jianying::{JianyingDraftExportResult, export_chapter_jianying_draft};
pub use subtitle::{
    align_shots_to_timeline, allocate_clip_group_timings, build_subtitle_cues, clean_subtitle_text,
    format_lrc, format_lrc_timestamp, format_srt, format_srt_timestamp, speech_weight,
    write_lrc_file, write_srt_file,
};

#[cfg(test)]
mod tests {
    use super::*;
    use id3::{Tag, TagLike};
    use novelvoice_domain::{
        AudioExportSettings, BgmMode, Clip, ClipStatus, MasteringPreset, Segment, SegmentType,
    };
    use std::collections::HashMap;
    use std::f32::consts::PI;

    fn make_tone_wav(path: &std::path::Path, sr: u32, dur_sec: f32, freq: f32, amp: f32, pad_silence_sec: f32) {
        let pad_frames = (sr as f32 * pad_silence_sec) as usize;
        let tone_frames = (sr as f32 * dur_sec) as usize;
        let mut samples = vec![0.0f32; (pad_frames * 2 + tone_frames) * 2];
        for i in 0..tone_frames {
            let v = (2.0 * PI * freq * (i as f32) / (sr as f32)).sin() * amp;
            let idx = (pad_frames + i) * 2;
            samples[idx] = v;
            samples[idx + 1] = v;
        }
        let buf = AudioBufferF32 {
            sample_rate: sr,
            channels: 2,
            samples,
        };
        encode_wav(&buf, path).unwrap();
    }

    #[test]
    fn broadcast_mastering_hits_minus_16_lufs_and_true_peak_ceiling_with_bgm_ducking_and_id3() {
        let tmp = tempfile::tempdir().unwrap();
        let clip1_path = tmp.path().join("clip1_quiet_24k.wav");
        let clip2_path = tmp.path().join("clip2_loud_48k.wav");
        let bgm_path = tmp.path().join("bgm_loop.wav");
        let out_mp3 = tmp.path().join("001_第一章.mp3");

        // 模拟极端真实场景：不同采样率（24kHz & 48kHz）、不同电平（极小声 0.04 & 较大声 0.65）、前后大段多余静音
        make_tone_wav(&clip1_path, 24000, 1.8, 330.0, 0.04, 0.45);
        make_tone_wav(&clip2_path, 48000, 1.8, 440.0, 0.65, 0.45);
        make_tone_wav(&bgm_path, 44100, 1.5, 180.0, 0.25, 0.0);

        let segments = vec![
            Segment {
                id: "c0001-p001-s01".to_string(),
                chapter_id: "c0001".to_string(),
                seq_order: 1,
                seg_type: SegmentType::Narration,
                speaker_id: "narrator".to_string(),
                raw_text: "第一句旁白。".to_string(),
                pause_after_ms: 300,
                ..Default::default()
            },
            Segment {
                id: "c0001-p001-s02".to_string(),
                chapter_id: "c0001".to_string(),
                seq_order: 2,
                seg_type: SegmentType::Dialogue,
                speaker_id: "char_1".to_string(),
                raw_text: "“第二句对白！”".to_string(),
                pause_after_ms: 400,
                ..Default::default()
            },
        ];

        let mut clips = HashMap::new();
        clips.insert(
            "c0001-p001-s01".to_string(),
            Clip {
                id: "cl1".to_string(),
                chapter_id: "c0001".to_string(),
                segment_id: "c0001-p001-s01".to_string(),
                file_path: clip1_path.to_string_lossy().to_string(),
                status: ClipStatus::Done,
                ..Default::default()
            },
        );
        clips.insert(
            "c0001-p001-s02".to_string(),
            Clip {
                id: "cl2".to_string(),
                chapter_id: "c0001".to_string(),
                segment_id: "c0001-p001-s02".to_string(),
                file_path: clip2_path.to_string_lossy().to_string(),
                status: ClipStatus::Done,
                ..Default::default()
            },
        );

        let settings = AudioExportSettings {
            format: "mp3".to_string(),
            mp3_bitrate_kbps: 192,
            normalize_loudness: true,
            trim_clip_silence: true,
            level_clip_loudness: true,
            bgm_enable_ducking: true,
            mastering_preset: MasteringPreset::Broadcast,
            pause_chapter_head_ms: 300,
            pause_chapter_tail_ms: 300,
            ..Default::default()
        };
        let plan = AudioMixPlan {
            bgm_mode: BgmMode::Fixed,
            fixed_bgm_path: Some(bgm_path),
            bgm_volume_db: -18.0,
            fade_in_sec: 0.6,
            fade_out_sec: 0.8,
            tail_hold_sec: 0.6,
            enable_auto_ducking: true,
        };
        let meta = AudioMetadata {
            book_title: "雪中测试传".to_string(),
            author: "测试作者".to_string(),
            chapter_title: "第一章 风起".to_string(),
            track_no: 1,
        };

        let res = AudioEngine::assemble_chapter(
            &segments,
            &clips,
            &out_mp3,
            &settings,
            Some(&plan),
            &meta,
            Some(2),
        )
        .expect("母带导出应成功");

        assert!(out_mp3.is_file());
        assert!(res.duration_sec > 4.0 && res.duration_sec < 8.0);
        // 验证广播级响度标准：-16.0 LUFS ± 0.6 LU，且真峰值 <= -1.4 dBTP（零削波）
        assert!(
            (res.integrated_lufs - (-16.0)).abs() <= 0.6,
            "期望 -16.0 ± 0.6 LUFS，实际 {:.2} LUFS",
            res.integrated_lufs
        );
        assert!(
            res.true_peak_dbtp <= -1.35,
            "期望真峰值 <= -1.35 dBTP，实际 {:.2} dBTP",
            res.true_peak_dbtp
        );

        // 反向用 symphonia 解码产出的真实 MP3 并校验 ID3v2.3 标签
        let decoded_mp3 = decode_audio_to_f32_stereo(&out_mp3).unwrap();
        assert_eq!(decoded_mp3.sample_rate, 44100);
        let probed_dur = probe_duration_fast(&out_mp3);
        assert!((probed_dur - res.duration_sec).abs() < 0.3);

        let tag = Tag::read_from_path(&out_mp3).unwrap();
        assert_eq!(tag.title(), Some("第一章 风起"));
        assert_eq!(tag.album(), Some("雪中测试传"));
        assert_eq!(tag.artist(), Some("测试作者"));
        assert_eq!(tag.track(), Some(1));

        // 验证带字幕与 ID3 内嵌歌词的完整导出
        let out_mp3_sub = tmp.path().join("001_第一章_sub.mp3");
        let mut spk_names = HashMap::new();
        spk_names.insert("narrator".to_string(), "旁白".to_string());
        spk_names.insert("char_1".to_string(), "徐凤年".to_string());
        let sub_cfg = novelvoice_domain::SubtitleSettings {
            export_srt: true,
            export_lrc: true,
            embed_mp3_lyrics: true,
            include_speaker_prefix: true,
            max_chars_per_cue: 20,
            ..Default::default()
        };
        let res_sub = AudioEngine::assemble_chapter_with_subtitles(
            &segments,
            &clips,
            &out_mp3_sub,
            &settings,
            Some(&plan),
            &meta,
            Some(2),
            Some(&spk_names),
            Some(&sub_cfg),
        )
        .expect("带字幕母带导出应成功");
        assert_eq!(res_sub.timeline_entries.len(), 2);
        assert!(res_sub.timeline_entries[0].start_ms >= 280);
        assert!(res_sub.timeline_entries[1].start_ms > res_sub.timeline_entries[0].end_ms);
        assert!(res_sub.srt_path.as_ref().unwrap().is_file());
        assert!(res_sub.lrc_path.as_ref().unwrap().is_file());
        let srt_body = std::fs::read_to_string(res_sub.srt_path.as_ref().unwrap()).unwrap();
        assert!(srt_body.contains("徐凤年："));
        let tag_sub = Tag::read_from_path(&out_mp3_sub).unwrap();
        assert!(tag_sub.synchronised_lyrics().next().is_some());
        assert!(tag_sub.lyrics().next().is_some());
    }

    #[test]
    fn export_concurrency_resolves_auto_and_clamped_manual_and_reports_progress() {
        let auto = resolve_export_concurrency(0);
        assert!((1..=6).contains(&auto));
        assert_eq!(resolve_export_concurrency(1), 1);
        assert_eq!(resolve_export_concurrency(4), 4);
        assert_eq!(resolve_export_concurrency(99), 16);

        let tmp = tempfile::tempdir().unwrap();
        let clip_a = tmp.path().join("a.wav");
        let clip_b = tmp.path().join("b.wav");
        make_tone_wav(&clip_a, 24000, 1.0, 440.0, 0.2, 0.1);
        make_tone_wav(&clip_b, 24000, 1.0, 520.0, 0.2, 0.1);

        let segments = vec![
            Segment {
                id: "c1-p001-s01".to_string(),
                seg_type: SegmentType::Narration,
                speaker_id: "narrator".to_string(),
                raw_text: "测试第一句。".to_string(),
                pause_after_ms: 200,
                ..Default::default()
            },
            Segment {
                id: "c1-p001-s02".to_string(),
                seg_type: SegmentType::Dialogue,
                speaker_id: "char_1".to_string(),
                raw_text: "测试第二句。".to_string(),
                pause_after_ms: 200,
                ..Default::default()
            },
        ];
        let mut clips = HashMap::new();
        clips.insert(
            "c1-p001-s01".to_string(),
            Clip {
                id: "clip_1".to_string(),
                segment_id: "c1-p001-s01".to_string(),
                file_path: clip_a.to_string_lossy().to_string(),
                status: ClipStatus::Done,
                ..Default::default()
            },
        );
        clips.insert(
            "c1-p001-s02".to_string(),
            Clip {
                id: "clip_2".to_string(),
                segment_id: "c1-p001-s02".to_string(),
                file_path: clip_b.to_string_lossy().to_string(),
                status: ClipStatus::Done,
                ..Default::default()
            },
        );

        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<ExportProgress>::new()));
        let ev_clone = std::sync::Arc::clone(&events);
        let hook: ExportProgressHook = std::sync::Arc::new(move |p| {
            ev_clone.lock().unwrap().push(p);
        });

        let out_mp3 = tmp.path().join("progress_test.mp3");
        let settings = AudioExportSettings::default();
        let meta = AudioMetadata::default();
        AudioEngine::assemble_chapter_with_progress(
            &segments,
            &clips,
            &out_mp3,
            &settings,
            None,
            &meta,
            Some(2),
            None,
            None,
            Some(hook),
        )
        .expect("带进度回调的母带导出应成功");

        let collected = events.lock().unwrap();
        assert!(!collected.is_empty());
        assert!(collected.iter().any(|e| e.phase == "decoding"));
        assert!(collected.iter().any(|e| e.phase == "mastering"));
        assert!(collected.iter().any(|e| e.phase == "encoding"));
        assert_eq!(collected.last().unwrap().phase, "done");
        assert_eq!(collected.last().unwrap().percent, 100);
        for pair in collected.windows(2) {
            assert!(
                pair[1].percent >= pair[0].percent,
                "进度百分比不应倒退：{} -> {}",
                pair[0].percent,
                pair[1].percent
            );
        }
    }
}

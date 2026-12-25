//! 高品质音频编码器（权威 LAME MP3 / 16-bit TPDF 抖动 WAV）与 ID3v2.3 标签写入。

use id3::frame::{Lyrics, SynchronisedLyrics, SynchronisedLyricsType, TimestampFormat};
use id3::{Tag, TagLike, Version};
use mp3lame_encoder::{Bitrate, Builder, InterleavedPcm, Quality};
use novelvoice_domain::SubtitleCue;
use std::fs::{self, File};
use std::io::Write;
use std::mem::MaybeUninit;
use std::path::Path;

use crate::decode::{AudioBufferF32, AudioError};

#[derive(Debug, Clone, Default)]
pub struct AudioMetadata {
    pub book_title: String,
    pub author: String,
    pub chapter_title: String,
    pub track_no: u32,
}

fn select_lame_bitrate(kbps: u32) -> Bitrate {
    match kbps {
        0..=79 => Bitrate::Kbps64,
        80..=111 => Bitrate::Kbps96,
        112..=143 => Bitrate::Kbps128,
        144..=175 => Bitrate::Kbps160,
        176..=223 => Bitrate::Kbps192,
        224..=287 => Bitrate::Kbps256,
        _ => Bitrate::Kbps320,
    }
}

/// 将单块 `f32` PCM 转为带轻度 TPDF 抖动（Dithering）的 `i16` PCM，避免为长章节整段分配巨型 `Vec<i16>`。
fn dither_f32_chunk_into(samples: &[f32], state: &mut u64, out: &mut Vec<i16>) {
    out.clear();
    out.reserve(samples.len());
    let mut next_unit = || -> f32 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        ((*state >> 40) as f32) / ((1u32 << 24) as f32)
    };

    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let dither = (next_unit() - next_unit()) / 32768.0;
        let scaled = ((clamped + dither) * 32767.0).round();
        out.push(scaled.clamp(-32768.0, 32767.0) as i16);
    }
}

/// 使用权威 LAME 编码器导出高品质立体声 MP3（原子写入，默认不含内嵌歌词）。
pub fn encode_mp3(
    buf: &AudioBufferF32,
    output_path: &Path,
    bitrate_kbps: u32,
    meta: Option<&AudioMetadata>,
) -> Result<(), AudioError> {
    encode_mp3_with_lyrics(buf, output_path, bitrate_kbps, meta, None)
}

/// 使用权威 LAME 编码器导出高品质立体声 MP3（分块抖动编码，并将 ID3 元数据与同步歌词一次合并落盘）。
pub fn encode_mp3_with_lyrics(
    buf: &AudioBufferF32,
    output_path: &Path,
    bitrate_kbps: u32,
    meta: Option<&AudioMetadata>,
    lyrics_cues: Option<&[SubtitleCue]>,
) -> Result<(), AudioError> {
    encode_mp3_with_lyrics_progress(buf, output_path, bitrate_kbps, meta, lyrics_cues, None)
}

/// 带分块编码进度回调的 LAME MP3 导出：`on_chunk(done_frames, total_frames)`。
pub fn encode_mp3_with_lyrics_progress(
    buf: &AudioBufferF32,
    output_path: &Path,
    bitrate_kbps: u32,
    meta: Option<&AudioMetadata>,
    lyrics_cues: Option<&[SubtitleCue]>,
    on_chunk: Option<&dyn Fn(usize, usize)>,
) -> Result<(), AudioError> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut builder =
        Builder::new().ok_or_else(|| AudioError::Message("初始化 LAME 编码器失败".to_string()))?;
    builder
        .set_num_channels(2)
        .map_err(|e| AudioError::Message(format!("LAME 设置声道失败：{e:?}")))?;
    builder
        .set_sample_rate(buf.sample_rate)
        .map_err(|e| AudioError::Message(format!("LAME 设置采样率失败：{e:?}")))?;
    builder
        .set_brate(select_lame_bitrate(bitrate_kbps))
        .map_err(|e| AudioError::Message(format!("LAME 设置码率失败：{e:?}")))?;
    builder
        .set_quality(Quality::Best)
        .map_err(|e| AudioError::Message(format!("LAME 设置编码质量失败：{e:?}")))?;

    let mut encoder = builder
        .build()
        .map_err(|e| AudioError::Message(format!("构建 LAME 编码器失败：{e:?}")))?;

    let tmp_path = novelvoice_infra::unique_temp_path(output_path, "mp3");
    let mut file = File::create(&tmp_path)?;

    // 分块抖动 + 分块编码，避免超大章节一次性分配数百 MB `Vec<i16>` 与 MP3 缓冲
    let chunk_frames = 44100 * 4; // 每次 4 秒
    let chunk_samples = chunk_frames * 2;
    let total_frames = (buf.samples.len() / 2).max(1);
    let mut done_frames = 0usize;
    let out_cap = mp3lame_encoder::max_required_buffer_size(chunk_frames);
    let mut out_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); out_cap];
    let mut pcm_chunk: Vec<i16> = Vec::with_capacity(chunk_samples);
    let mut dither_state: u64 = 0x9E37_79B9_7F4A_7C15;

    for chunk in buf.samples.chunks(chunk_samples) {
        dither_f32_chunk_into(chunk, &mut dither_state, &mut pcm_chunk);
        let input = InterleavedPcm(&pcm_chunk);
        let written = encoder
            .encode(input, &mut out_buf)
            .map_err(|e| AudioError::Message(format!("LAME 编码失败：{e:?}")))?;
        if written > 0 {
            let bytes = unsafe { std::slice::from_raw_parts(out_buf.as_ptr() as *const u8, written) };
            file.write_all(bytes)?;
        }
        done_frames = (done_frames + chunk.len() / 2).min(total_frames);
        if let Some(cb) = on_chunk {
            cb(done_frames, total_frames);
        }
    }

    let mut flush_buf: Vec<MaybeUninit<u8>> = vec![MaybeUninit::uninit(); 16384];
    let flushed = encoder
        .flush::<mp3lame_encoder::FlushNoGap>(&mut flush_buf)
        .map_err(|e| AudioError::Message(format!("LAME flush 失败：{e:?}")))?;
    if flushed > 0 {
        let bytes = unsafe { std::slice::from_raw_parts(flush_buf.as_ptr() as *const u8, flushed) };
        file.write_all(bytes)?;
    }
    file.flush()?;
    drop(file);

    if meta.is_some() || lyrics_cues.is_some_and(|c| !c.is_empty()) {
        let _ = write_mp3_tags_combined(&tmp_path, meta, lyrics_cues);
    }

    novelvoice_infra::replace_file_atomic(&tmp_path, output_path)?;
    Ok(())
}

/// 导出 16-bit PCM 标准立体声 WAV（分块 TPDF 抖动，原子写入）。
pub fn encode_wav(buf: &AudioBufferF32, output_path: &Path) -> Result<(), AudioError> {
    encode_wav_with_progress(buf, output_path, None)
}

/// 带分块编码进度回调的 WAV 导出：`on_chunk(done_frames, total_frames)`。
pub fn encode_wav_with_progress(
    buf: &AudioBufferF32,
    output_path: &Path,
    on_chunk: Option<&dyn Fn(usize, usize)>,
) -> Result<(), AudioError> {
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = novelvoice_infra::unique_temp_path(output_path, "wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: buf.sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(&tmp_path, spec)
        .map_err(|e| AudioError::Message(format!("创建 WAV 文件失败：{e}")))?;
    let chunk_samples = 44100 * 4 * 2;
    let total_frames = (buf.samples.len() / 2).max(1);
    let mut done_frames = 0usize;
    let mut pcm_chunk: Vec<i16> = Vec::with_capacity(chunk_samples);
    let mut dither_state: u64 = 0x9E37_79B9_7F4A_7C15;
    for chunk in buf.samples.chunks(chunk_samples) {
        dither_f32_chunk_into(chunk, &mut dither_state, &mut pcm_chunk);
        for &sample in &pcm_chunk {
            writer
                .write_sample(sample)
                .map_err(|e| AudioError::Message(format!("写入 WAV 采样失败：{e}")))?;
        }
        done_frames = (done_frames + chunk.len() / 2).min(total_frames);
        if let Some(cb) = on_chunk {
            cb(done_frames, total_frames);
        }
    }
    writer
        .finalize()
        .map_err(|e| AudioError::Message(format!("完成 WAV 写入失败：{e}")))?;
    novelvoice_infra::replace_file_atomic(&tmp_path, output_path)?;
    Ok(())
}

fn write_mp3_tags_combined(
    mp3_path: &Path,
    meta: Option<&AudioMetadata>,
    lyrics_cues: Option<&[SubtitleCue]>,
) -> Result<(), AudioError> {
    let mut tag = Tag::read_from_path(mp3_path).unwrap_or_else(|_| Tag::new());
    if let Some(m) = meta {
        if !m.chapter_title.is_empty() {
            tag.set_title(&m.chapter_title);
        }
        if !m.book_title.is_empty() {
            tag.set_album(&m.book_title);
        }
        if !m.author.is_empty() {
            tag.set_artist(&m.author);
        }
        if m.track_no > 0 {
            tag.set_track(m.track_no);
        }
    }
    if let Some(cues) = lyrics_cues
        && !cues.is_empty() {
            let sylt_content: Vec<(u32, String)> = cues
                .iter()
                .map(|c| (c.start_ms.min(u32::MAX as u64) as u32, c.text.clone()))
                .collect();
            tag.add_frame(SynchronisedLyrics {
                lang: "zho".to_string(),
                timestamp_format: TimestampFormat::Ms,
                content_type: SynchronisedLyricsType::Lyrics,
                description: "NovelVoice Subtitles".to_string(),
                content: sylt_content,
            });
            let default_meta = AudioMetadata::default();
            let lrc_text = crate::subtitle::format_lrc(cues, meta.unwrap_or(&default_meta));
            tag.add_frame(Lyrics {
                lang: "zho".to_string(),
                description: String::new(),
                text: lrc_text,
            });
        }
    tag.write_to_path(mp3_path, Version::Id3v23)
        .map_err(|e| AudioError::Message(format!("写入 ID3 标签失败：{e}")))
}

pub fn write_mp3_id3_tags(mp3_path: &Path, meta: &AudioMetadata) -> Result<(), AudioError> {
    let mut tag = Tag::read_from_path(mp3_path).unwrap_or_else(|_| Tag::new());
    if !meta.chapter_title.is_empty() {
        tag.set_title(&meta.chapter_title);
    }
    if !meta.book_title.is_empty() {
        tag.set_album(&meta.book_title);
    }
    if !meta.author.is_empty() {
        tag.set_artist(&meta.author);
    }
    if meta.track_no > 0 {
        tag.set_track(meta.track_no);
    }
    tag.write_to_path(mp3_path, Version::Id3v23)
        .map_err(|e| AudioError::Message(format!("写入 ID3 标签失败：{e}")))
}

/// 将字幕作为 ID3v2.3 同步歌词（SYLT）+ 非同步 LRC 文本（USLT）内嵌写入 MP3。
pub fn write_mp3_lyrics_tags(
    mp3_path: &Path,
    cues: &[SubtitleCue],
    meta: &AudioMetadata,
) -> Result<(), AudioError> {
    if cues.is_empty() {
        return Ok(());
    }
    let mut tag = Tag::read_from_path(mp3_path).unwrap_or_else(|_| Tag::new());

    // 1. SYLT（标准同步时间戳帧）
    let sylt_content: Vec<(u32, String)> = cues
        .iter()
        .map(|c| (c.start_ms.min(u32::MAX as u64) as u32, c.text.clone()))
        .collect();
    tag.add_frame(SynchronisedLyrics {
        lang: "zho".to_string(),
        timestamp_format: TimestampFormat::Ms,
        content_type: SynchronisedLyricsType::Lyrics,
        description: "NovelVoice Subtitles".to_string(),
        content: sylt_content,
    });

    // 2. USLT（兼容主流国产播放器识别内嵌 LRC 文本）
    let lrc_text = crate::subtitle::format_lrc(cues, meta);
    tag.add_frame(Lyrics {
        lang: "zho".to_string(),
        description: String::new(),
        text: lrc_text,
    });

    tag.write_to_path(mp3_path, Version::Id3v23)
        .map_err(|e| AudioError::Message(format!("写入 MP3 内嵌歌词标签失败：{e}")))
}

//! 基于 symphonia 的多格式音频解码器（MP3 / WAV / FLAC / OGG / AAC / M4A）与极速时长探测。

use std::fs::File;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("音频 IO 错误：{0}")]
    Io(#[from] std::io::Error),
    #[error("音频处理失败：{0}")]
    Message(String),
}

/// 内存交错 32-bit 浮点立体声 PCM（L, R, L, R...），动态范围 > 1500 dB。
#[derive(Debug, Clone)]
pub struct AudioBufferF32 {
    pub sample_rate: u32,
    pub channels: usize, // 固定归一化为 2（立体声）
    pub samples: Vec<f32>,
}

impl AudioBufferF32 {
    pub fn empty(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            channels: 2,
            samples: Vec::new(),
        }
    }

    pub fn num_frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels
        }
    }

    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.num_frames() as f64 / self.sample_rate as f64
        }
    }

    pub fn silence(sample_rate: u32, duration_ms: u32) -> Self {
        let frames = ((sample_rate as f64 * duration_ms as f64) / 1000.0).round() as usize;
        Self {
            sample_rate,
            channels: 2,
            samples: vec![0.0f32; frames * 2],
        }
    }
}

/// 极速探测音频时长（优先读取容器头，无额外进程开销）。
pub fn probe_duration_fast(path: &Path) -> f64 {
    let Ok(file) = File::open(path) else {
        return 0.0;
    };
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let Ok(probed) = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) else {
        return 0.0;
    };
    let mut format = probed.format;
    let Some(track) = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
    else {
        return 0.0;
    };

    let params = &track.codec_params;
    if let (Some(n_frames), Some(sr)) = (params.n_frames, params.sample_rate)
        && sr > 0 && n_frames > 0 {
            return n_frames as f64 / sr as f64;
        }
    if let (Some(n_frames), Some(tb)) = (params.n_frames, params.time_base) {
        let time = tb.calc_time(n_frames);
        return time.seconds as f64 + time.frac;
    }

    // 若容器未写总帧数（例如部分无 Xing 头的 CBR MP3），流式累加帧数而不把 PCM 采样存入内存
    let track_id = track.id;
    let mut sample_rate = params.sample_rate.unwrap_or(44100);
    let Ok(mut decoder) =
        symphonia::default::get_codecs().make(params, &DecoderOptions::default())
    else {
        return 0.0;
    };
    let mut total_frames: u64 = 0;
    loop {
        let packet = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        if let Ok(decoded) = decoder.decode(&packet) {
            sample_rate = decoded.spec().rate.max(1);
            total_frames = total_frames.saturating_add(decoded.frames() as u64);
        }
    }
    if sample_rate == 0 {
        0.0
    } else {
        total_frames as f64 / sample_rate as f64
    }
}

/// 将任意受支持音频文件完整解码为交错立体声 `f32` PCM。
pub fn decode_audio_to_f32_stereo(path: &Path) -> Result<AudioBufferF32, AudioError> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Message(format!("无法识别音频格式（{}）：{e}", path.display())))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioError::Message(format!("音频文件不含有效音轨：{}", path.display())))?;

    let track_id = track.id;
    let mut sample_rate = track.codec_params.sample_rate.unwrap_or(44100);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| AudioError::Message(format!("不支持的音频编码（{}）：{e}", path.display())))?;

    let mut stereo_samples: Vec<f32> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(pkt) => pkt,
            Err(SymphoniaError::IoError(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => {
                if !stereo_samples.is_empty() {
                    break;
                }
                return Err(AudioError::Message(format!(
                    "读取音频包失败（{}）：{err}",
                    path.display()
                )));
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => {
                return Err(AudioError::Message(format!(
                    "解码音频失败（{}）：{err}",
                    path.display()
                )));
            }
        };

        let spec = *decoded.spec();
        sample_rate = spec.rate;
        let src_channels = spec.channels.count().max(1);
        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }

        let buf = sample_buf.get_or_insert_with(|| SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        if buf.capacity() < frames * src_channels {
            *buf = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        let raw = buf.samples();

        stereo_samples.reserve(frames * 2);
        match src_channels {
            1 => {
                for &s in raw {
                    stereo_samples.push(s);
                    stereo_samples.push(s);
                }
            }
            2 => {
                stereo_samples.extend_from_slice(raw);
            }
            ch => {
                // 多声道下混至立体声（前左/前右 + 其余声道轻混）
                for frame in raw.chunks_exact(ch) {
                    let l = frame[0];
                    let r = frame[1];
                    let center = if ch >= 3 { frame[2] * 0.707 } else { 0.0 };
                    stereo_samples.push((l + center).clamp(-1.0, 1.0));
                    stereo_samples.push((r + center).clamp(-1.0, 1.0));
                }
            }
        }
    }

    Ok(AudioBufferF32 {
        sample_rate,
        channels: 2,
        samples: stereo_samples,
    })
}

//! 广播级 32-bit 浮点音频 DSP 管线：
//! - 高精度 FFT Sinc 重采样（rubato）
//! - 气口保护首尾静音裁剪 + 平滑余弦淡入淡出
//! - 片段级有效语音 RMS 温和响度均衡（恒定增益无抽吸）
//! - BGM 立体声无缝循环 + 淡入淡出 + Lookahead 侧链自动闪避（Sidechain Ducking）
//! - 广播级真双遍 EBU R128 响度归一（-16.0 LUFS）+ 真峰值防削波软限幅（-1.5 dBTP）

use ebur128::{EbuR128, Mode};
use novelvoice_domain::Segment;
use rubato::{FftFixedIn, Resampler};
use std::f32::consts::PI;

use crate::decode::{AudioBufferF32, AudioError};

pub const TARGET_SAMPLE_RATE: u32 = 44100;

/// 片段级动态保护预设：为叫喊、呻吟、耳语保留真实音量反差与气声尾音，避免被统一拉平。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipDspProfile {
    #[default]
    Normal,
    Scream,
    Groan,
    Whisper,
}

impl ClipDspProfile {
    pub fn merge_priority(self, other: Self) -> Self {
        let rank = |p: Self| match p {
            Self::Normal => 0,
            Self::Whisper => 1,
            Self::Groan => 2,
            Self::Scream => 3,
        };
        if rank(other) > rank(self) { other } else { self }
    }
}

pub fn dsp_profile_for_segment(seg: &Segment) -> ClipDspProfile {
    match seg.vocal_intensity.trim().to_ascii_lowercase().as_str() {
        "scream" | "screaming" | "shout" | "shouting" => return ClipDspProfile::Scream,
        "groan" | "groaning" | "moan" | "moaning" | "pant" | "panting" | "sob" | "sobbing" => {
            return ClipDspProfile::Groan;
        }
        "whisper" | "whispering" => return ClipDspProfile::Whisper,
        _ => {}
    }

    let sfx = seg.sfx_before.trim().to_ascii_lowercase();
    let em = seg.emotion.trim().to_ascii_lowercase();
    let dir = seg.direction.trim();
    let annot_lower = seg.annotated_text.to_ascii_lowercase();
    let script_lower = seg.tts_script.to_ascii_lowercase();

    if matches!(sfx.as_str(), "screaming" | "shouting")
        || em == "hysterical"
        || annot_lower.contains("[screaming]")
        || script_lower.contains("[screaming")
        || ["惨叫", "尖叫", "嘶吼", "怒吼", "惊叫", "痛呼", "嚎叫", "破音"]
            .iter()
            .any(|kw| dir.contains(kw))
    {
        return ClipDspProfile::Scream;
    }

    if matches!(
        sfx.as_str(),
        "groaning"
            | "moaning"
            | "panting"
            | "sobbing"
            | "crying loudly"
            | "whimpering"
            | "wailing"
            | "choking"
    ) || ["[groaning", "[moaning", "[panting", "[sobbing", "[whimpering"]
        .iter()
        .any(|tag| annot_lower.contains(tag) || script_lower.contains(tag))
        || ["呻吟", "痛吟", "低吟", "喘息", "气喘", "抽泣", "呜咽", "闷哼", "哭嚎"]
            .iter()
            .any(|kw| dir.contains(kw))
    {
        return ClipDspProfile::Groan;
    }

    if annot_lower.contains("<whisper>")
        || annot_lower.contains("[whispering]")
        || ["耳语", "气声", "极轻声"].iter().any(|kw| dir.contains(kw))
    {
        return ClipDspProfile::Whisper;
    }

    ClipDspProfile::Normal
}

/// 使用 `rubato::FftFixedIn` 将立体声 `f32` 音频高精度重采样到目标采样率。
pub fn resample_stereo(buf: AudioBufferF32, target_sr: u32) -> Result<AudioBufferF32, AudioError> {
    if buf.sample_rate == target_sr || buf.samples.is_empty() {
        return Ok(AudioBufferF32 {
            sample_rate: target_sr,
            channels: 2,
            samples: buf.samples,
        });
    }

    let num_frames = buf.num_frames();
    let mut left = Vec::with_capacity(num_frames);
    let mut right = Vec::with_capacity(num_frames);
    for pair in buf.samples.as_chunks::<2>().0 {
        left.push(pair[0]);
        right.push(pair[1]);
    }

    let chunk_size = 1024usize;
    let mut resampler = FftFixedIn::<f32>::new(
        buf.sample_rate as usize,
        target_sr as usize,
        chunk_size,
        2,
        2,
    )
    .map_err(|e| AudioError::Message(format!("初始化重采样器失败：{e}")))?;

    let expected_frames =
        ((num_frames as f64 * target_sr as f64) / buf.sample_rate as f64).round() as usize;
    let delay = resampler.output_delay();
    let target_total_out = delay + expected_frames;

    let mut out_left: Vec<f32> = Vec::with_capacity(target_total_out + 2048);
    let mut out_right: Vec<f32> = Vec::with_capacity(target_total_out + 2048);

    let mut in_bufs = vec![vec![0.0f32; chunk_size], vec![0.0f32; chunk_size]];
    let mut out_bufs = resampler.output_buffer_allocate(true);

    let mut pos = 0usize;
    while pos < num_frames {
        let end = (pos + chunk_size).min(num_frames);
        let len = end - pos;
        in_bufs[0][..len].copy_from_slice(&left[pos..end]);
        in_bufs[1][..len].copy_from_slice(&right[pos..end]);
        if len < chunk_size {
            in_bufs[0][len..].fill(0.0);
            in_bufs[1][len..].fill(0.0);
        }
        let (_, out_len) = resampler
            .process_into_buffer(&in_bufs, &mut out_bufs, None)
            .map_err(|e| AudioError::Message(format!("音频重采样失败：{e}")))?;
        out_left.extend_from_slice(&out_bufs[0][..out_len]);
        out_right.extend_from_slice(&out_bufs[1][..out_len]);
        pos = end;
    }

    // 喂入尾部零填充以完整 flush FFT 重采样器内部 output_delay，避免句尾被截断 10~25ms
    if out_left.len() < target_total_out {
        in_bufs[0].fill(0.0);
        in_bufs[1].fill(0.0);
        while out_left.len() < target_total_out {
            let (_, out_len) = resampler
                .process_into_buffer(&in_bufs, &mut out_bufs, None)
                .map_err(|e| AudioError::Message(format!("音频重采样尾部刷新失败：{e}")))?;
            if out_len == 0 {
                break;
            }
            out_left.extend_from_slice(&out_bufs[0][..out_len]);
            out_right.extend_from_slice(&out_bufs[1][..out_len]);
        }
    }

    // 精确裁剪输出长度匹配原始时长，消除首部 FFT 延迟与末尾填充空白
    let start = delay.min(out_left.len());
    let take = expected_frames.min(out_left.len().saturating_sub(start));

    let mut interleaved = Vec::with_capacity(take * 2);
    for i in start..(start + take) {
        interleaved.push(out_left[i]);
        interleaved.push(out_right[i]);
    }

    Ok(AudioBufferF32 {
        sample_rate: target_sr,
        channels: 2,
        samples: interleaved,
    })
}

/// 温和裁剪首尾纯死寂空白，并在起止处施加平滑余弦淡入淡出（Cosine Taper）彻底消除拼接“咔哒”声。
pub fn trim_silence_and_fade(buf: &mut AudioBufferF32, trim_silence: bool, fade_ms: i32) {
    trim_silence_and_fade_with_profile(buf, trim_silence, fade_ms, ClipDspProfile::Normal);
}

/// 支持按发声类型动态调整静音阈值与气口保留时长的首尾裁剪：
/// - `Normal`：`-52 dBFS`，头保留 60ms / 尾保留 110ms
/// - `Scream`：`-55 dBFS`，头保留 70ms / 尾保留 160ms（保护嘶吼余韵）
/// - `Groan` / `Whisper`：`-60 dBFS`，头保留 100ms / 尾保留 200ms/180ms（防止切掉微弱气声与喘息）
pub fn trim_silence_and_fade_with_profile(
    buf: &mut AudioBufferF32,
    trim_silence: bool,
    fade_ms: i32,
    profile: ClipDspProfile,
) {
    let total_frames = buf.num_frames();
    if total_frames == 0 || buf.sample_rate == 0 {
        return;
    }

    let (threshold_db, head_keep_sec, tail_keep_sec) = match profile {
        ClipDspProfile::Normal => (-52.0_f32, 0.060_f64, 0.110_f64),
        ClipDspProfile::Scream => (-55.0_f32, 0.070_f64, 0.160_f64),
        ClipDspProfile::Groan => (-60.0_f32, 0.100_f64, 0.200_f64),
        ClipDspProfile::Whisper => (-60.0_f32, 0.100_f64, 0.180_f64),
    };

    if trim_silence && buf.duration_sec() >= 0.25 {
        let win_frames = ((buf.sample_rate as f64 * 0.01) as usize).max(64); // 10ms 窗口
        let threshold_sq = 10.0_f32.powf(threshold_db / 10.0);

        let mut first_active_frame: Option<usize> = None;
        let mut last_active_frame: Option<usize> = None;

        let mut frame = 0usize;
        while frame < total_frames {
            let end_frame = (frame + win_frames).min(total_frames);
            let slice = &buf.samples[(frame * 2)..(end_frame * 2)];
            let mean_sq: f32 = slice.iter().map(|&x| x * x).sum::<f32>() / (slice.len().max(1) as f32);
            if mean_sq >= threshold_sq {
                if first_active_frame.is_none() {
                    first_active_frame = Some(frame);
                }
                last_active_frame = Some(end_frame);
            }
            frame = end_frame;
        }

        if let (Some(fa), Some(la)) = (first_active_frame, last_active_frame) {
            let head_keep = (buf.sample_rate as f64 * head_keep_sec) as usize;
            let tail_keep = (buf.sample_rate as f64 * tail_keep_sec) as usize;
            let cut_start = fa.saturating_sub(head_keep);
            let cut_end = (la + tail_keep).min(total_frames);
            if cut_end > cut_start && (cut_start > 0 || cut_end < total_frames) {
                let src_start = cut_start * 2;
                let src_end = cut_end * 2;
                buf.samples.copy_within(src_start..src_end, 0);
                buf.samples.truncate(src_end - src_start);
            }
        }
    }

    let frames = buf.num_frames();
    if fade_ms > 0 && frames > 16 {
        let fade_in_frames = ((buf.sample_rate as f64 * (fade_ms.clamp(2, 40) as f64) / 1000.0) as usize)
            .min(frames / 3);
        let fade_out_frames =
            ((buf.sample_rate as f64 * ((fade_ms + 2).clamp(2, 50) as f64) / 1000.0) as usize)
                .min(frames / 3);

        for i in 0..fade_in_frames {
            let t = i as f32 / fade_in_frames.max(1) as f32;
            let gain = 0.5 * (1.0 - (PI * t).cos()); // 平滑 S 型余弦淡入
            buf.samples[i * 2] *= gain;
            buf.samples[i * 2 + 1] *= gain;
        }
        for i in 0..fade_out_frames {
            let t = i as f32 / fade_out_frames.max(1) as f32;
            let gain = 0.5 * (1.0 - (PI * t).cos());
            let idx = frames - 1 - i;
            buf.samples[idx * 2] *= gain;
            buf.samples[idx * 2 + 1] *= gain;
        }
    }
}

/// 片段级有效语音段 RMS 温和响度均衡（恒定增益 + tanh 软拐点保护），返回施加的增益 dB。
pub fn level_clip_rms_in_place(buf: &mut AudioBufferF32) -> f32 {
    level_clip_rms_with_profile(buf, ClipDspProfile::Normal)
}

/// 按发声动态类型执行温和 RMS 均衡：保留惨叫的高能量冲击力，以及呻吟/耳语的轻弱质感，不把全部声音拉成一条直线。
pub fn level_clip_rms_with_profile(buf: &mut AudioBufferF32, profile: ClipDspProfile) -> f32 {
    let total_frames = buf.num_frames();
    if total_frames == 0 || buf.sample_rate == 0 {
        return 0.0;
    }

    let (target_dbfs, pull_ratio, min_gain_db, max_gain_db, voice_floor_db) = match profile {
        ClipDspProfile::Normal => (-19.0_f32, 0.80_f32, -8.0_f32, 10.0_f32, -45.0_f32),
        ClipDspProfile::Scream => (-16.5_f32, 0.45_f32, -3.5_f32, 8.0_f32, -45.0_f32),
        ClipDspProfile::Groan => (-21.5_f32, 0.35_f32, -6.0_f32, 4.5_f32, -52.0_f32),
        ClipDspProfile::Whisper => (-23.0_f32, 0.30_f32, -6.0_f32, 3.5_f32, -52.0_f32),
    };

    let win_frames = ((buf.sample_rate as f64 * 0.02) as usize).max(64); // 20ms 窗口
    let voice_floor_sq = 10.0_f32.powf(voice_floor_db / 10.0);

    let mut active_sq_sum = 0.0_f64;
    let mut active_win_count = 0usize;

    let mut frame = 0usize;
    while frame < total_frames {
        let end = (frame + win_frames).min(total_frames);
        let slice = &buf.samples[(frame * 2)..(end * 2)];
        let mean_sq = slice.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>()
            / (slice.len().max(1) as f64);
        if mean_sq >= voice_floor_sq as f64 {
            active_sq_sum += mean_sq;
            active_win_count += 1;
        }
        frame = end;
    }

    if active_win_count == 0 {
        return 0.0;
    }

    let active_rms = (active_sq_sum / active_win_count as f64).sqrt().max(1e-6);
    let measured_dbfs = (20.0 * active_rms.log10()) as f32;
    let delta_db = target_dbfs - measured_dbfs;
    let applied_db = (delta_db * pull_ratio).clamp(min_gain_db, max_gain_db);
    if applied_db.abs() < 1.2 {
        return 0.0;
    }

    let gain = 10.0_f32.powf(applied_db / 20.0);
    let knee = 0.85_f32;
    let headroom = 0.11_f32; // 最大峰值柔限至 0.96

    for s in &mut buf.samples {
        let mut v = *s * gain;
        let av = v.abs();
        if av > knee {
            let shaped = knee + headroom * ((av - knee) / headroom).tanh();
            v = if v >= 0.0 { shaped } else { -shaped };
        }
        *s = v;
    }

    applied_db
}

/// 专业 BGM 混音（原地版本，零额外全章大数组分配）：立体声无缝循环 + 片头淡入 / 片尾尾音保持 + 淡出 + 25ms Lookahead 侧链自动闪避。
pub fn mix_bgm_with_ducking_in_place(
    voice: &mut AudioBufferF32,
    bgm: &AudioBufferF32,
    bgm_volume_db: f64,
    fade_in_sec: f64,
    fade_out_sec: f64,
    tail_hold_sec: f64,
    enable_auto_ducking: bool,
) {
    let sr = voice.sample_rate;
    let voice_frames = voice.num_frames();
    let tail_frames = ((tail_hold_sec.max(0.0) * sr as f64).round()) as usize;
    let total_frames = voice_frames + tail_frames;
    let bgm_frames = bgm.num_frames();

    if total_frames == 0 || bgm_frames == 0 {
        return;
    }

    if tail_frames > 0 {
        voice.samples.resize(total_frames * 2, 0.0);
    }

    let total_dur = total_frames as f64 / sr as f64;
    let eff_fade_in = fade_in_sec.clamp(0.0, total_dur * 0.25);
    let eff_fade_out = fade_out_sec.clamp(0.0, total_dur * 0.30);
    let fade_in_frames = (eff_fade_in * sr as f64).round() as usize;
    let fade_out_frames = (eff_fade_out * sr as f64).round() as usize;
    let fade_out_start = total_frames.saturating_sub(fade_out_frames);

    let bgm_base_gain = 10.0_f32.powf((bgm_volume_db as f32) / 20.0);
    let lookahead = ((0.025 * sr as f64).round() as usize).min(total_frames);
    let attack_coeff = (-1.0 / (0.025 * sr as f32)).exp();
    let release_coeff = (-1.0 / (0.380 * sr as f32)).exp();
    let threshold = 10.0_f32.powf(-34.0 / 20.0);
    let max_duck_gain = 10.0_f32.powf(-7.5 / 20.0);
    let mut env = 0.0_f32;

    let loop_xfade = ((0.015 * sr as f64) as usize).min(bgm_frames / 8);

    for f in 0..total_frames {
        let duck_gain = if enable_auto_ducking {
            let probe_f = f + lookahead;
            let v_amp = if probe_f < voice_frames {
                let l = voice.samples[probe_f * 2].abs();
                let r = voice.samples[probe_f * 2 + 1].abs();
                l.max(r)
            } else {
                0.0
            };
            if v_amp > env {
                env = attack_coeff * env + (1.0 - attack_coeff) * v_amp;
            } else {
                env = release_coeff * env + (1.0 - release_coeff) * v_amp;
            }
            if env <= threshold {
                1.0
            } else {
                let over = ((env - threshold) / (threshold * 3.0)).clamp(0.0, 1.0);
                let smooth = 0.5 * (1.0 - (PI * over).cos());
                1.0 - smooth * (1.0 - max_duck_gain)
            }
        } else {
            1.0
        };

        let bf = f % bgm_frames;
        let mut bl = bgm.samples[bf * 2];
        let mut br = bgm.samples[bf * 2 + 1];
        if f >= bgm_frames && bf < loop_xfade {
            let t = bf as f32 / loop_xfade.max(1) as f32;
            let prev_f = bgm_frames - loop_xfade + bf;
            bl = bl * t + bgm.samples[prev_f * 2] * (1.0 - t);
            br = br * t + bgm.samples[prev_f * 2 + 1] * (1.0 - t);
        }

        let mut env_gain = bgm_base_gain * duck_gain;
        if fade_in_frames > 0 && f < fade_in_frames {
            let t = f as f32 / fade_in_frames as f32;
            env_gain *= 0.5 * (1.0 - (PI * t).cos());
        }
        if fade_out_frames > 0 && f >= fade_out_start {
            let rem = total_frames.saturating_sub(1).saturating_sub(f);
            let t = (rem as f32 / fade_out_frames as f32).clamp(0.0, 1.0);
            env_gain *= 0.5 * (1.0 - (PI * t).cos());
        }

        voice.samples[f * 2] += bl * env_gain;
        voice.samples[f * 2 + 1] += br * env_gain;
    }
}

/// 专业 BGM 混音：立体声无缝循环 + 片头淡入 / 片尾尾音保持 + 淡出 + Lookahead 侧链自动闪避。
pub fn mix_bgm_with_ducking(
    voice: &AudioBufferF32,
    bgm: &AudioBufferF32,
    bgm_volume_db: f64,
    fade_in_sec: f64,
    fade_out_sec: f64,
    tail_hold_sec: f64,
    enable_auto_ducking: bool,
) -> AudioBufferF32 {
    let mut cloned = voice.clone();
    mix_bgm_with_ducking_in_place(
        &mut cloned,
        bgm,
        bgm_volume_db,
        fade_in_sec,
        fade_out_sec,
        tail_hold_sec,
        enable_auto_ducking,
    );
    cloned
}

/// 测量立体声 `f32` 音频的 EBU R128 集成响度（LUFS）与 4x 过采样真峰值（dBTP）。
pub fn measure_loudness_lufs_and_true_peak(buf: &AudioBufferF32) -> Result<(f64, f64), AudioError> {
    measure_loudness_lufs_and_true_peak_with_progress(buf, None)
}

fn measure_loudness_lufs_and_true_peak_with_progress(
    buf: &AudioBufferF32,
    on_progress: Option<&dyn Fn(usize, usize)>,
) -> Result<(f64, f64), AudioError> {
    if buf.samples.is_empty() || buf.sample_rate == 0 {
        return Ok((-70.0, -70.0));
    }
    let mut meter = EbuR128::new(2, buf.sample_rate, Mode::I | Mode::TRUE_PEAK)
        .map_err(|e| AudioError::Message(format!("初始化 EBU R128 响度计失败：{e:?}")))?;

    let chunk_samples = (buf.sample_rate as usize).max(1) * 5 * 2; // 每 5 秒上报一次进度
    let total_samples = buf.samples.len();
    let mut done_samples = 0usize;
    for chunk in buf.samples.chunks(chunk_samples) {
        meter
            .add_frames_f32(chunk)
            .map_err(|e| AudioError::Message(format!("EBU R128 测量失败：{e:?}")))?;
        done_samples += chunk.len();
        if let Some(cb) = on_progress {
            cb(done_samples, total_samples);
        }
    }

    let lufs = meter.loudness_global().unwrap_or(-70.0);
    let tp_l = meter.true_peak(0).unwrap_or(0.0);
    let tp_r = meter.true_peak(1).unwrap_or(0.0);
    let max_tp = tp_l.max(tp_r).max(1e-7);
    let tp_db = 20.0 * max_tp.log10();
    Ok((lufs, tp_db))
}

/// 广播级真双遍母带处理：
/// 1. 精确扫描全章 EBU R128 Integrated LUFS；
/// 2. 施加纯线性恒定增益对齐至目标响度（默认 `-16.0 LUFS`，零动态抽吸）；
/// 3. 施加平滑透明 Lookahead 真峰值限制器（`-1.5 dBTP` 上限），彻底防止 MP3 编码与 DAC 削波失真。
pub fn master_ebu_r128_two_pass(
    buf: &mut AudioBufferF32,
    target_lufs: f64,
    ceiling_dbtp: f64,
    apply_loudness_norm: bool,
) -> Result<(f64, f64), AudioError> {
    master_ebu_r128_two_pass_with_progress(buf, target_lufs, ceiling_dbtp, apply_loudness_norm, None)
}

pub type MasteringProgressCallback<'a> = &'a dyn Fn(u8, &str);

/// 带细粒度进度回调的双遍 EBU R128 母带处理（`progress_pct` 范围 `0..=100`）。
pub fn master_ebu_r128_two_pass_with_progress(
    buf: &mut AudioBufferF32,
    target_lufs: f64,
    ceiling_dbtp: f64,
    apply_loudness_norm: bool,
    on_progress: Option<MasteringProgressCallback<'_>>,
) -> Result<(f64, f64), AudioError> {
    if buf.samples.is_empty() || buf.sample_rate == 0 {
        return Ok((-70.0, -70.0));
    }

    if apply_loudness_norm {
        if let Some(cb) = on_progress {
            cb(0, "EBU R128 第一遍响度扫描...");
        }
        let pass1_cb = |done: usize, total: usize| {
            if let Some(cb) = on_progress {
                let pct = ((done as u64 * 40) / total.max(1) as u64).min(40) as u8;
                cb(pct, "EBU R128 第一遍响度扫描...");
            }
        };
        let (measured_lufs, _) =
            measure_loudness_lufs_and_true_peak_with_progress(buf, Some(&pass1_cb))?;
        if measured_lufs.is_finite() && measured_lufs > -60.0 {
            if let Some(cb) = on_progress {
                cb(45, "施加线性增益对齐 -16.0 LUFS...");
            }
            let gain_db = (target_lufs - measured_lufs).clamp(-18.0, 18.0);
            let linear_gain = 10.0_f32.powf((gain_db as f32) / 20.0);
            for s in &mut buf.samples {
                *s *= linear_gain;
            }
        }
    }

    if let Some(cb) = on_progress {
        cb(55, "执行 -1.5 dBTP 真峰值限幅...");
    }
    // 透明 Lookahead 峰值限制器（保护 MP3 编码余量，防间样本削波）
    let ceiling = 10.0_f32.powf((ceiling_dbtp as f32) / 20.0).min(0.95);
    apply_transparent_peak_limiter(buf, ceiling);

    // 若 4x 过采样真峰值因间样本略超上限，再补一次极轻线性微调确保严格 <= ceiling_dbtp
    // 线性恒定缩放对 LUFS 与 dBTP 的平移量完全等于 trim_db，无需再做第 3 遍全章扫描
    let pass2_cb = |done: usize, total: usize| {
        if let Some(cb) = on_progress {
            let pct = 65 + ((done as u64 * 33) / total.max(1) as u64).min(33) as u8;
            cb(pct, "EBU R128 第二遍真峰值复核...");
        }
    };
    let (final_lufs, final_tp_db) =
        measure_loudness_lufs_and_true_peak_with_progress(buf, Some(&pass2_cb))?;
    if final_tp_db > ceiling_dbtp + 0.05 {
        let trim_db = ceiling_dbtp - final_tp_db;
        let trim_lin = 10.0_f32.powf((trim_db as f32) / 20.0);
        for s in &mut buf.samples {
            *s *= trim_lin;
        }
        if let Some(cb) = on_progress {
            cb(100, "EBU R128 母带归一完成");
        }
        return Ok((final_lufs + trim_db, final_tp_db + trim_db));
    }

    if let Some(cb) = on_progress {
        cb(100, "EBU R128 母带归一完成");
    }
    Ok((final_lufs, final_tp_db))
}

fn apply_transparent_peak_limiter(buf: &mut AudioBufferF32, ceiling: f32) {
    use std::collections::VecDeque;

    let frames = buf.num_frames();
    if frames == 0 {
        return;
    }
    let sr = buf.sample_rate.max(8000) as f32;
    let attack_frames = ((0.004 * sr) as usize).max(16); // 4ms Lookahead
    let attack_step = 1.0_f32 / attack_frames as f32;
    let release_coeff = (-1.0 / (0.080 * sr)).exp(); // 80ms 平滑释放

    // 单遍 O(N) 滑窗单调队列 Lookahead 峰值限制器：内存恒定 ~2 KB（替代原两份全章增益大数组）
    let mut deque: VecDeque<(usize, f32)> = VecDeque::with_capacity(attack_frames + 2);
    let mut win_end = 0usize;
    let mut cur_gain = 1.0_f32;

    for f in 0..frames {
        let target_end = (f + attack_frames).min(frames - 1);
        while win_end <= target_end {
            let p = buf.samples[win_end * 2]
                .abs()
                .max(buf.samples[win_end * 2 + 1].abs());
            let g = if p > ceiling { ceiling / p } else { 1.0 };
            while let Some(&(_, back_g)) = deque.back() {
                if back_g >= g {
                    deque.pop_back();
                } else {
                    break;
                }
            }
            deque.push_back((win_end, g));
            win_end += 1;
        }
        while let Some(&(idx, _)) = deque.front() {
            if idx < f {
                deque.pop_front();
            } else {
                break;
            }
        }

        let min_future_gain = deque.front().map(|&(_, g)| g).unwrap_or(1.0);
        if min_future_gain < cur_gain {
            cur_gain = (cur_gain - (1.0 - min_future_gain) * attack_step).max(min_future_gain);
        } else {
            cur_gain = release_coeff * cur_gain + (1.0 - release_coeff) * min_future_gain;
        }

        let l = (buf.samples[f * 2] * cur_gain).clamp(-ceiling, ceiling);
        let r = (buf.samples[f * 2 + 1] * cur_gain).clamp(-ceiling, ceiling);
        buf.samples[f * 2] = l;
        buf.samples[f * 2 + 1] = r;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsp_profile_preserves_contrast_between_scream_and_groan() {
        let scream_seg = Segment {
            vocal_intensity: "scream".to_string(),
            ..Default::default()
        };
        assert_eq!(dsp_profile_for_segment(&scream_seg), ClipDspProfile::Scream);

        let groan_seg = Segment {
            sfx_before: "groaning".to_string(),
            ..Default::default()
        };
        assert_eq!(dsp_profile_for_segment(&groan_seg), ClipDspProfile::Groan);

        // 同样偏低电平(-28 dBFS)的音频，Normal 会大幅拉高，而 Groan 只会温和抬升以保留低吟虚弱感
        let make_quiet = || {
            let amp = 10.0_f32.powf(-28.0 / 20.0);
            let sr = 44100u32;
            let frames = (sr as usize) / 2;
            let mut samples = Vec::with_capacity(frames * 2);
            for i in 0..frames {
                let v = (2.0 * PI * 300.0 * (i as f32) / (sr as f32)).sin() * amp;
                samples.push(v);
                samples.push(v);
            }
            AudioBufferF32 {
                sample_rate: sr,
                channels: 2,
                samples,
            }
        };

        let mut normal_buf = make_quiet();
        let mut groan_buf = make_quiet();
        let g_normal = level_clip_rms_with_profile(&mut normal_buf, ClipDspProfile::Normal);
        let g_groan = level_clip_rms_with_profile(&mut groan_buf, ClipDspProfile::Groan);
        assert!(g_normal > g_groan + 2.0, "Normal={g_normal}, Groan={g_groan}");
    }

    #[test]
    fn resample_stereo_flushes_delay_without_tail_truncation() {
        let sr_in = 24000u32;
        let frames_in = 12000usize; // 0.5 秒
        let mut samples = Vec::with_capacity(frames_in * 2);
        for i in 0..frames_in {
            let v = (2.0 * PI * 440.0 * (i as f32) / (sr_in as f32)).sin() * 0.4;
            samples.push(v);
            samples.push(v);
        }
        let raw = AudioBufferF32 {
            sample_rate: sr_in,
            channels: 2,
            samples,
        };
        let out = resample_stereo(raw, TARGET_SAMPLE_RATE).unwrap();
        let expected_frames =
            ((frames_in as f64 * TARGET_SAMPLE_RATE as f64) / sr_in as f64).round() as usize;
        assert_eq!(out.num_frames(), expected_frames);
        // 末尾 20ms 应保留真实波形能量，而非被截断
        let tail = &out.samples[out.samples.len().saturating_sub(1760)..];
        let tail_peak = tail.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
        assert!(tail_peak > 0.1, "重采样尾部能量过低，可能被截断：{tail_peak}");
    }
}

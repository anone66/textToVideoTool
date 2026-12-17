//! 广播级 32-bit 浮点音频 DSP 管线：
//! - 高精度 FFT Sinc 重采样（rubato）
//! - 气口保护首尾静音裁剪 + 平滑余弦淡入淡出
//! - 片段级有效语音 RMS 温和响度均衡（恒定增益无抽吸）
//! - BGM 立体声无缝循环 + 淡入淡出 + Lookahead 侧链自动闪避（Sidechain Ducking）
//! - 广播级真双遍 EBU R128 响度归一（-16.0 LUFS）+ 真峰值防削波软限幅（-1.5 dBTP）

use ebur128::{EbuR128, Mode};
use rubato::{FftFixedIn, Resampler};
use std::f32::consts::PI;

use crate::decode::{AudioBufferF32, AudioError};

pub const TARGET_SAMPLE_RATE: u32 = 44100;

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
    for pair in buf.samples.chunks_exact(2) {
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

    let mut out_left: Vec<f32> = Vec::with_capacity(
        (num_frames as f64 * target_sr as f64 / buf.sample_rate as f64) as usize + 2048,
    );
    let mut out_right: Vec<f32> = Vec::with_capacity(out_left.capacity());

    let mut pos = 0usize;
    while pos < num_frames {
        let end = (pos + chunk_size).min(num_frames);
        let mut c_l = left[pos..end].to_vec();
        let mut c_r = right[pos..end].to_vec();
        if c_l.len() < chunk_size {
            c_l.resize(chunk_size, 0.0);
            c_r.resize(chunk_size, 0.0);
        }
        let waves_out = resampler
            .process(&[c_l, c_r], None)
            .map_err(|e| AudioError::Message(format!("音频重采样失败：{e}")))?;
        out_left.extend_from_slice(&waves_out[0]);
        out_right.extend_from_slice(&waves_out[1]);
        pos = end;
    }

    // 精确裁剪输出长度匹配原始时长，消除末尾 FFT 填充空白
    let expected_frames =
        ((num_frames as f64 * target_sr as f64) / buf.sample_rate as f64).round() as usize;
    let delay = resampler.output_delay();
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

/// 温和裁剪首尾超过 `-52 dBFS` 的纯死寂空白：头部保留 60ms、尾部保留 110ms 完整保护气息与尾音，
/// 并在起止处施加平滑余弦淡入淡出（Cosine Taper）彻底消除拼接“咔哒”声。
pub fn trim_silence_and_fade(buf: &mut AudioBufferF32, trim_silence: bool, fade_ms: i32) {
    let total_frames = buf.num_frames();
    if total_frames == 0 || buf.sample_rate == 0 {
        return;
    }

    if trim_silence && buf.duration_sec() >= 0.25 {
        let win_frames = ((buf.sample_rate as f64 * 0.01) as usize).max(64); // 10ms 窗口
        let threshold_sq = 10.0_f32.powf(-52.0 / 10.0); // -52 dBFS 能量阈值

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
            let head_keep = (buf.sample_rate as f64 * 0.060) as usize; // 60ms
            let tail_keep = (buf.sample_rate as f64 * 0.110) as usize; // 110ms
            let cut_start = fa.saturating_sub(head_keep);
            let cut_end = (la + tail_keep).min(total_frames);
            if cut_end > cut_start && (cut_start > 0 || cut_end < total_frames) {
                buf.samples = buf.samples[(cut_start * 2)..(cut_end * 2)].to_vec();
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
    let total_frames = buf.num_frames();
    if total_frames == 0 || buf.sample_rate == 0 {
        return 0.0;
    }

    let target_dbfs = -19.0_f32;
    let pull_ratio = 0.80_f32;
    let min_gain_db = -8.0_f32;
    let max_gain_db = 10.0_f32;

    let win_frames = ((buf.sample_rate as f64 * 0.02) as usize).max(64); // 20ms 窗口
    let voice_floor_sq = 10.0_f32.powf(-45.0 / 10.0); // > -45 dBFS 视为有效人声帧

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
    let sr = voice.sample_rate;
    let voice_frames = voice.num_frames();
    let tail_frames = ((tail_hold_sec.max(0.0) * sr as f64).round()) as usize;
    let total_frames = voice_frames + tail_frames;
    let bgm_frames = bgm.num_frames();

    if total_frames == 0 || bgm_frames == 0 {
        return voice.clone();
    }

    let total_dur = total_frames as f64 / sr as f64;
    let eff_fade_in = fade_in_sec.clamp(0.0, total_dur * 0.25);
    let eff_fade_out = fade_out_sec.clamp(0.0, total_dur * 0.30);
    let fade_in_frames = (eff_fade_in * sr as f64).round() as usize;
    let fade_out_frames = (eff_fade_out * sr as f64).round() as usize;
    let fade_out_start = total_frames.saturating_sub(fade_out_frames);

    let bgm_base_gain = 10.0_f32.powf((bgm_volume_db as f32) / 20.0);

    // 若开启智能侧链闪避，预先计算带 25ms Lookahead 的人声包络（毫秒级极快）
    let mut duck_gains: Vec<f32> = if enable_auto_ducking {
        let lookahead = ((0.025 * sr as f64).round() as usize).min(total_frames);
        let attack_coeff = (-1.0 / (0.025 * sr as f32)).exp();
        let release_coeff = (-1.0 / (0.380 * sr as f32)).exp();
        let threshold = 10.0_f32.powf(-34.0 / 20.0); // -34 dBFS 人声触发闪避
        let max_duck_gain = 10.0_f32.powf(-7.5 / 20.0); // 人声朗读时额外柔和压低 7.5 dB

        let mut env = 0.0_f32;
        let mut gains = Vec::with_capacity(total_frames);
        for f in 0..total_frames {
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
            let g = if env <= threshold {
                1.0
            } else {
                let over = ((env - threshold) / (threshold * 3.0)).clamp(0.0, 1.0);
                // 余弦插值实现极其顺滑的音乐压低曲线
                let smooth = 0.5 * (1.0 - (PI * over).cos());
                1.0 - smooth * (1.0 - max_duck_gain)
            };
            gains.push(g);
        }
        gains
    } else {
        Vec::new()
    };

    // 淡化 BGM 循环接缝（首尾 15ms 交叉微渐变防止循环跳变）
    let loop_xfade = ((0.015 * sr as f64) as usize).min(bgm_frames / 8);

    let mut out = vec![0.0f32; total_frames * 2];
    for f in 0..total_frames {
        let vl = if f < voice_frames { voice.samples[f * 2] } else { 0.0 };
        let vr = if f < voice_frames { voice.samples[f * 2 + 1] } else { 0.0 };

        let bf = f % bgm_frames;
        let mut bl = bgm.samples[bf * 2];
        let mut br = bgm.samples[bf * 2 + 1];
        if f >= bgm_frames && bf < loop_xfade {
            let t = bf as f32 / loop_xfade.max(1) as f32;
            let prev_f = bgm_frames - loop_xfade + bf;
            bl = bl * t + bgm.samples[prev_f * 2] * (1.0 - t);
            br = br * t + bgm.samples[prev_f * 2 + 1] * (1.0 - t);
        }

        let mut env_gain = bgm_base_gain;
        if fade_in_frames > 0 && f < fade_in_frames {
            let t = f as f32 / fade_in_frames as f32;
            env_gain *= 0.5 * (1.0 - (PI * t).cos());
        }
        if fade_out_frames > 0 && f >= fade_out_start {
            let rem = total_frames.saturating_sub(1).saturating_sub(f);
            let t = (rem as f32 / fade_out_frames as f32).clamp(0.0, 1.0);
            env_gain *= 0.5 * (1.0 - (PI * t).cos());
        }
        if !duck_gains.is_empty() {
            env_gain *= duck_gains[f];
        }

        out[f * 2] = vl + bl * env_gain;
        out[f * 2 + 1] = vr + br * env_gain;
    }

    duck_gains.clear();
    AudioBufferF32 {
        sample_rate: sr,
        channels: 2,
        samples: out,
    }
}

/// 测量立体声 `f32` 音频的 EBU R128 集成响度（LUFS）与 4x 过采样真峰值（dBTP）。
pub fn measure_loudness_lufs_and_true_peak(buf: &AudioBufferF32) -> Result<(f64, f64), AudioError> {
    if buf.samples.is_empty() || buf.sample_rate == 0 {
        return Ok((-70.0, -70.0));
    }
    let mut meter = EbuR128::new(2, buf.sample_rate, Mode::I | Mode::TRUE_PEAK)
        .map_err(|e| AudioError::Message(format!("初始化 EBU R128 响度计失败：{e:?}")))?;
    meter
        .add_frames_f32(&buf.samples)
        .map_err(|e| AudioError::Message(format!("EBU R128 测量失败：{e:?}")))?;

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
    if buf.samples.is_empty() || buf.sample_rate == 0 {
        return Ok((-70.0, -70.0));
    }

    if apply_loudness_norm {
        let (measured_lufs, _) = measure_loudness_lufs_and_true_peak(buf)?;
        if measured_lufs.is_finite() && measured_lufs > -60.0 {
            let gain_db = (target_lufs - measured_lufs).clamp(-18.0, 18.0);
            let linear_gain = 10.0_f32.powf((gain_db as f32) / 20.0);
            for s in &mut buf.samples {
                *s *= linear_gain;
            }
        }
    }

    // 透明 Lookahead 峰值限制器（保护 MP3 编码余量，防间样本削波）
    let ceiling = 10.0_f32.powf((ceiling_dbtp as f32) / 20.0).min(0.95);
    apply_transparent_peak_limiter(buf, ceiling);

    // 若 4x 过采样真峰值因间样本略超上限，再补一次极轻线性微调确保严格 <= ceiling_dbtp
    let (final_lufs, final_tp_db) = measure_loudness_lufs_and_true_peak(buf)?;
    if final_tp_db > ceiling_dbtp + 0.05 {
        let trim_db = ceiling_dbtp - final_tp_db;
        let trim_lin = 10.0_f32.powf((trim_db as f32) / 20.0);
        for s in &mut buf.samples {
            *s *= trim_lin;
        }
        return measure_loudness_lufs_and_true_peak(buf);
    }

    Ok((final_lufs, final_tp_db))
}

fn apply_transparent_peak_limiter(buf: &mut AudioBufferF32, ceiling: f32) {
    let frames = buf.num_frames();
    if frames == 0 {
        return;
    }
    let sr = buf.sample_rate.max(8000) as f32;
    let attack_frames = ((0.004 * sr) as usize).max(16); // 4ms Lookahead
    let release_coeff = (-1.0 / (0.080 * sr)).exp(); // 80ms 平滑释放

    // 计算每帧所需瞬时压限增益
    let mut target_gains = vec![1.0_f32; frames];
    for f in 0..frames {
        let peak = buf.samples[f * 2].abs().max(buf.samples[f * 2 + 1].abs());
        if peak > ceiling {
            target_gains[f] = ceiling / peak;
        }
    }

    // 向前传播 Lookahead 最小包络，避免突兀瞬态硬削波
    let mut lookahead_gains = target_gains.clone();
    for f in (0..frames).rev() {
        let g = target_gains[f];
        if g < 1.0 {
            let start = f.saturating_sub(attack_frames);
            for k in start..f {
                let t = (k - start) as f32 / (f - start).max(1) as f32;
                let ramp = 1.0 - (1.0 - g) * t;
                if ramp < lookahead_gains[k] {
                    lookahead_gains[k] = ramp;
                }
            }
        }
    }

    let mut cur_gain = 1.0_f32;
    for f in 0..frames {
        let tg = lookahead_gains[f];
        if tg < cur_gain {
            cur_gain = tg;
        } else {
            cur_gain = release_coeff * cur_gain + (1.0 - release_coeff) * tg;
        }
        let l = (buf.samples[f * 2] * cur_gain).clamp(-ceiling, ceiling);
        let r = (buf.samples[f * 2 + 1] * cur_gain).clamp(-ceiling, ceiling);
        buf.samples[f * 2] = l;
        buf.samples[f * 2 + 1] = r;
    }
}

import { ArrayBufferTarget, Muxer } from "mp4-muxer";
import { api, toAssetUrl } from "@/lib/tauri";
import type { StoryboardShot, SubtitleCue } from "@/types/models";

export interface ChapterVideoExportOptions {
  audioPath: string;
  shots: StoryboardShot[];
  cues: SubtitleCue[];
  aspectRatio: string;
  includeSubtitles: boolean;
  outputPath: string;
  onProgress?: (stage: string, percent: number) => void;
}

export interface ChapterVideoExportResult {
  outputPath: string;
  bytesWritten: number;
  durationSec: number;
  width: number;
  height: number;
  framesEncoded: number;
}

function resolveCanvasSize(aspectRatio: string): { width: number; height: number } {
  switch (aspectRatio.trim()) {
    case "9:16":
      return { width: 720, height: 1280 };
    case "4:3":
      return { width: 960, height: 720 };
    case "1:1":
      return { width: 960, height: 960 };
    default:
      return { width: 1280, height: 720 };
  }
}

function uint8ToBase64(bytes: Uint8Array): string {
  let binary = "";
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) {
    const sub = bytes.subarray(i, Math.min(i + step, bytes.length));
    binary += String.fromCharCode(...sub);
  }
  return btoa(binary);
}

function wrapSubtitleLines(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxWidth: number,
  maxLines = 2
): string[] {
  const clean = text.replace(/\s+/g, " ").trim();
  if (!clean) return [];
  const lines: string[] = [];
  let current = "";
  for (const ch of clean) {
    const candidate = current + ch;
    if (ctx.measureText(candidate).width > maxWidth && current.length > 0) {
      lines.push(current);
      current = ch;
      if (lines.length >= maxLines - 1) {
        break;
      }
    } else {
      current = candidate;
    }
  }
  const consumedLen = lines.reduce((acc, l) => acc + l.length, 0);
  const rest = clean.slice(consumedLen);
  if (rest) {
    let last = rest;
    while (last.length > 1 && ctx.measureText(last).width > maxWidth) {
      last = last.slice(0, -1);
    }
    if (last.length < rest.length && last.length > 1) {
      last = `${last.slice(0, -1)}…`;
    }
    lines.push(last);
  }
  return lines.slice(0, maxLines);
}

function drawFrameToCanvas(
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  bitmap: ImageBitmap | null,
  subtitleText: string,
  includeSubtitles: boolean
) {
  ctx.fillStyle = "#0b0e14";
  ctx.fillRect(0, 0, width, height);

  const subBandH = includeSubtitles ? Math.round(height * 0.145) : 0;
  const imgAreaH = height - subBandH;

  if (bitmap) {
    const scale = Math.min(width / bitmap.width, imgAreaH / bitmap.height);
    const drawW = Math.round(bitmap.width * scale);
    const drawH = Math.round(bitmap.height * scale);
    const dx = Math.round((width - drawW) / 2);
    const dy = Math.round((imgAreaH - drawH) / 2);
    ctx.drawImage(bitmap, dx, dy, drawW, drawH);
  } else {
    ctx.fillStyle = "#161b26";
    ctx.fillRect(0, 0, width, imgAreaH);
    ctx.fillStyle = "rgba(255,255,255,0.35)";
    ctx.font = `500 ${Math.round(Math.min(width, height) * 0.032)}px "Microsoft YaHei", "PingFang SC", sans-serif`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText("暂无该段分镜画面", width / 2, imgAreaH / 2);
  }

  if (includeSubtitles) {
    ctx.fillStyle = "#0f131c";
    ctx.fillRect(0, imgAreaH, width, subBandH);
    ctx.fillStyle = "rgba(255,255,255,0.12)";
    ctx.fillRect(0, imgAreaH, width, 1);

    if (subtitleText.trim()) {
      const fontSize = Math.max(22, Math.round(Math.min(width, height) * 0.038));
      ctx.font = `600 ${fontSize}px "Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC", sans-serif`;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      const maxTextW = Math.round(width * 0.9);
      const lines = wrapSubtitleLines(ctx, subtitleText, maxTextW, 2);
      const lineHeight = Math.round(fontSize * 1.32);
      const startY =
        imgAreaH + subBandH / 2 - ((lines.length - 1) * lineHeight) / 2;

      ctx.lineWidth = Math.max(3, Math.round(fontSize * 0.14));
      ctx.strokeStyle = "rgba(0,0,0,0.85)";
      ctx.fillStyle = "#f8fafc";

      lines.forEach((line, idx) => {
        const y = Math.round(startY + idx * lineHeight);
        ctx.strokeText(line, width / 2, y);
        ctx.fillText(line, width / 2, y);
      });
    }
  }
}

async function pickSupportedVideoConfig(width: number, height: number): Promise<VideoEncoderConfig> {
  const candidates = ["avc1.4d002a", "avc1.640028", "avc1.42001f", "avc1.42E01E"];
  for (const codec of candidates) {
    const cfg: VideoEncoderConfig = {
      codec,
      width,
      height,
      bitrate: width * height >= 1280 * 720 ? 2_500_000 : 1_800_000,
      framerate: 25,
    };
    try {
      const support = await VideoEncoder.isConfigSupported(cfg);
      if (support.supported) {
        return cfg;
      }
    } catch {
      // try next codec profile
    }
  }
  throw new Error("当前系统 WebView2 不支持 H.264 WebCodecs 视频编码");
}

async function resampleAudioBuffer(
  src: AudioBuffer,
  targetRate: number
): Promise<AudioBuffer> {
  if (src.sampleRate === targetRate) return src;
  const offline = new OfflineAudioContext(
    src.numberOfChannels,
    Math.ceil(src.duration * targetRate),
    targetRate
  );
  const node = offline.createBufferSource();
  node.buffer = src;
  node.connect(offline.destination);
  node.start(0);
  return await offline.startRendering();
}

async function pickSupportedAudioConfig(
  audioBuffer: AudioBuffer
): Promise<{
  encoderConfig: AudioEncoderConfig;
  muxerCodec: "aac" | "opus";
  workingBuffer: AudioBuffer;
}> {
  const channels = Math.min(2, Math.max(1, audioBuffer.numberOfChannels));
  const aacRates = [audioBuffer.sampleRate, 48000, 44100];
  for (const rate of aacRates) {
    const cfg: AudioEncoderConfig = {
      codec: "mp4a.40.2",
      sampleRate: rate,
      numberOfChannels: channels,
      bitrate: 192_000,
    };
    try {
      const sup = await AudioEncoder.isConfigSupported(cfg);
      if (sup.supported) {
        const workingBuffer = await resampleAudioBuffer(audioBuffer, rate);
        return { encoderConfig: cfg, muxerCodec: "aac", workingBuffer };
      }
    } catch {
      // fallback
    }
  }

  const opusCfg: AudioEncoderConfig = {
    codec: "opus",
    sampleRate: 48000,
    numberOfChannels: channels,
    bitrate: 160_000,
  };
  const opusSup = await AudioEncoder.isConfigSupported(opusCfg);
  if (opusSup.supported) {
    const workingBuffer = await resampleAudioBuffer(audioBuffer, 48000);
    return { encoderConfig: opusCfg, muxerCodec: "opus", workingBuffer };
  }

  throw new Error("当前系统 WebView2 不支持 AAC / Opus WebCodecs 音频编码");
}

export async function exportChapterToMp4(
  opts: ChapterVideoExportOptions
): Promise<ChapterVideoExportResult> {
  if (
    typeof VideoEncoder === "undefined" ||
    typeof AudioEncoder === "undefined" ||
    typeof VideoFrame === "undefined" ||
    typeof AudioData === "undefined"
  ) {
    throw new Error("当前运行环境不支持 WebCodecs 视频编码，请确保 Windows Edge WebView2 已更新");
  }

  const report = (stage: string, pct: number) => {
    opts.onProgress?.(stage, Math.max(0, Math.min(100, Math.round(pct))));
  };

  report("正在读取并解码章节音频...", 4);
  const audioResp = await fetch(toAssetUrl(opts.audioPath));
  if (!audioResp.ok) {
    throw new Error(`读取章节音频失败（HTTP ${audioResp.status}）`);
  }
  const audioRaw = await audioResp.arrayBuffer();
  const audioCtx = new AudioContext();
  let decodedAudio: AudioBuffer;
  try {
    decodedAudio = await audioCtx.decodeAudioData(audioRaw.slice(0));
  } finally {
    await audioCtx.close().catch(() => {});
  }

  const durationMs = Math.max(500, Math.round(decodedAudio.duration * 1000));
  const { width, height } = resolveCanvasSize(opts.aspectRatio);

  // 预加载所有已生成的分镜图片（自动防空缺延展，杜绝黑屏闪烁）
  report("正在加载分镜图片资源...", 12);
  const sortedShots = [...opts.shots].sort((a, b) => a.shot_index - b.shot_index);
  const bitmapCache = new Map<string, ImageBitmap>();
  const uniquePaths = Array.from(
    new Set(
      sortedShots
        .filter((s) => s.status === "done" && s.image_path)
        .map((s) => s.image_path)
    )
  );
  for (let i = 0; i < uniquePaths.length; i++) {
    const p = uniquePaths[i];
    try {
      const r = await fetch(toAssetUrl(p));
      if (r.ok) {
        const blob = await r.blob();
        const bmp = await createImageBitmap(blob);
        bitmapCache.set(p, bmp);
      }
    } catch {
      // 跳过损坏的单张图，由邻近镜兜底
    }
    report("正在加载分镜图片资源...", 12 + ((i + 1) / Math.max(1, uniquePaths.length)) * 10);
  }

  const resolvedShotBitmaps: (ImageBitmap | null)[] = sortedShots.map((s) =>
    s.image_path ? bitmapCache.get(s.image_path) ?? null : null
  );
  // 前向/后向无缝兜底
  let lastValid: ImageBitmap | null = null;
  for (let i = 0; i < resolvedShotBitmaps.length; i++) {
    if (resolvedShotBitmaps[i]) lastValid = resolvedShotBitmaps[i];
    else if (lastValid) resolvedShotBitmaps[i] = lastValid;
  }
  let nextValid: ImageBitmap | null = null;
  for (let i = resolvedShotBitmaps.length - 1; i >= 0; i--) {
    if (resolvedShotBitmaps[i]) nextValid = resolvedShotBitmaps[i];
    else if (nextValid) resolvedShotBitmaps[i] = nextValid;
  }

  const findShotBitmapAt = (ms: number): ImageBitmap | null => {
    if (sortedShots.length === 0) return null;
    for (let i = 0; i < sortedShots.length; i++) {
      const sh = sortedShots[i];
      if (ms >= sh.start_ms && ms < sh.end_ms) {
        return resolvedShotBitmaps[i];
      }
    }
    return resolvedShotBitmaps[resolvedShotBitmaps.length - 1] ?? null;
  };

  const findSubtitleAt = (ms: number): string => {
    if (!opts.includeSubtitles || opts.cues.length === 0) return "";
    for (let i = 0; i < opts.cues.length; i++) {
      const c = opts.cues[i];
      if (ms >= c.start_ms && ms < c.end_ms) {
        return c.text;
      }
    }
    return "";
  };

  // 构建事件驱动帧时间点（每次画面/字幕变化 + 每 2 秒保底关键帧，极速编码且拖拽精准）
  const eventSet = new Set<number>([0]);
  for (const sh of sortedShots) {
    if (sh.start_ms > 0 && sh.start_ms < durationMs) eventSet.add(sh.start_ms);
  }
  if (opts.includeSubtitles) {
    for (const c of opts.cues) {
      if (c.start_ms > 0 && c.start_ms < durationMs) eventSet.add(c.start_ms);
      if (c.end_ms > 0 && c.end_ms < durationMs) eventSet.add(c.end_ms);
    }
  }
  for (let t = 2000; t < durationMs; t += 2000) {
    eventSet.add(t);
  }
  const rawTimes = Array.from(eventSet).sort((a, b) => a - b);
  const frameTimes: number[] = [];
  for (const t of rawTimes) {
    if (frameTimes.length === 0 || t - frameTimes[frameTimes.length - 1] >= 40) {
      frameTimes.push(t);
    }
  }

  const videoConfig = await pickSupportedVideoConfig(width, height);
  const { encoderConfig: audioConfig, muxerCodec, workingBuffer } =
    await pickSupportedAudioConfig(decodedAudio);

  const target = new ArrayBufferTarget();
  const muxer = new Muxer({
    target,
    video: {
      codec: "avc",
      width,
      height,
    },
    audio: {
      codec: muxerCodec,
      numberOfChannels: audioConfig.numberOfChannels,
      sampleRate: audioConfig.sampleRate,
    },
    fastStart: "in-memory",
    firstTimestampBehavior: "offset",
  });

  let encodeError: Error | null = null;
  const videoEncoder = new VideoEncoder({
    output: (chunk, meta) => muxer.addVideoChunk(chunk, meta),
    error: (err) => {
      encodeError = err instanceof Error ? err : new Error(String(err));
    },
  });
  videoEncoder.configure(videoConfig);

  const audioEncoder = new AudioEncoder({
    output: (chunk, meta) => muxer.addAudioChunk(chunk, meta),
    error: (err) => {
      encodeError = err instanceof Error ? err : new Error(String(err));
    },
  });
  audioEncoder.configure(audioConfig);

  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    throw new Error("无法创建 2D Canvas 渲染上下文");
  }

  try {
    // 1. 编码视频帧
    report(`正在渲染并编码视频画面（共 ${frameTimes.length} 帧）...`, 25);
    let lastKeyframeMs = -10_000;
    for (let i = 0; i < frameTimes.length; i++) {
      if (encodeError) throw encodeError;
      const startMs = frameTimes[i];
      const nextMs = i + 1 < frameTimes.length ? frameTimes[i + 1] : durationMs;
      const durMs = Math.max(40, nextMs - startMs);
      const bmp = findShotBitmapAt(startMs);
      const subText = findSubtitleAt(startMs);

      drawFrameToCanvas(ctx, width, height, bmp, subText, opts.includeSubtitles);

      const frame = new VideoFrame(canvas, {
        timestamp: startMs * 1000,
        duration: durMs * 1000,
      });
      const isKey = i === 0 || startMs - lastKeyframeMs >= 4000;
      if (isKey) lastKeyframeMs = startMs;
      videoEncoder.encode(frame, { keyFrame: isKey });
      frame.close();

      while (videoEncoder.encodeQueueSize > 8) {
        await new Promise((r) => setTimeout(r, 8));
      }
      if (i % 10 === 0 || i === frameTimes.length - 1) {
        report(
          `正在编码视频画面 (${i + 1}/${frameTimes.length})...`,
          25 + ((i + 1) / frameTimes.length) * 40
        );
        await new Promise((r) => setTimeout(r, 0));
      }
    }

    // 2. 编码音频流
    report("正在编码音频轨道...", 68);
    const chCount = audioConfig.numberOfChannels;
    const totalFrames = workingBuffer.length;
    const sampleRate = workingBuffer.sampleRate;
    const chunkFrames = 4096;
    const channelsData: Float32Array[] = [];
    for (let c = 0; c < chCount; c++) {
      channelsData.push(
        workingBuffer.getChannelData(Math.min(c, workingBuffer.numberOfChannels - 1))
      );
    }

    for (let offset = 0; offset < totalFrames; offset += chunkFrames) {
      if (encodeError) throw encodeError;
      const len = Math.min(chunkFrames, totalFrames - offset);
      const planar = new Float32Array(len * chCount);
      for (let c = 0; c < chCount; c++) {
        planar.set(channelsData[c].subarray(offset, offset + len), c * len);
      }
      const audioData = new AudioData({
        format: "f32-planar",
        sampleRate,
        numberOfFrames: len,
        numberOfChannels: chCount,
        timestamp: Math.round((offset / sampleRate) * 1_000_000),
        data: planar,
      });
      audioEncoder.encode(audioData);
      audioData.close();

      while (audioEncoder.encodeQueueSize > 16) {
        await new Promise((r) => setTimeout(r, 8));
      }
      if ((offset / chunkFrames) % 24 === 0) {
        report("正在编码音频轨道...", 68 + (offset / Math.max(1, totalFrames)) * 18);
        await new Promise((r) => setTimeout(r, 0));
      }
    }

    report("正在封装 MP4 文件...", 88);
    await videoEncoder.flush();
    await audioEncoder.flush();
    if (encodeError) throw encodeError;
    muxer.finalize();

    // 3. 分块写入本地磁盘
    const mp4Bytes = new Uint8Array(target.buffer);
    const writeChunkBytes = 1024 * 1024; // 1 MB / chunk
    let written = 0;
    for (let pos = 0; pos < mp4Bytes.length; pos += writeChunkBytes) {
      const slice = mp4Bytes.subarray(pos, Math.min(pos + writeChunkBytes, mp4Bytes.length));
      const b64 = uint8ToBase64(slice);
      written += await api.writeBinaryFileChunk({
        path: opts.outputPath,
        chunkBase64: b64,
        append: pos > 0,
      });
      report(
        "正在写入 MP4 文件...",
        90 + (written / Math.max(1, mp4Bytes.length)) * 10
      );
    }

    report("导出完成", 100);
    return {
      outputPath: opts.outputPath,
      bytesWritten: written,
      durationSec: durationMs / 1000,
      width,
      height,
      framesEncoded: frameTimes.length,
    };
  } finally {
    try {
      videoEncoder.close();
    } catch {
      // ignore
    }
    try {
      audioEncoder.close();
    } catch {
      // ignore
    }
    for (const bmp of bitmapCache.values()) {
      try {
        bmp.close();
      } catch {
        // ignore
      }
    }
  }
}

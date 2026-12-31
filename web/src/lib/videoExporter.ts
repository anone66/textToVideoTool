import { Muxer, StreamTarget } from "mp4-muxer";
import { api, isTauriRuntime, toAssetUrl } from "@/lib/tauri";
import type { StoryboardShot, SubtitleCue } from "@/types/models";

export interface ChapterVideoExportOptions {
  audioPath: string;
  shots: StoryboardShot[];
  cues: SubtitleCue[];
  aspectRatio: string;
  includeSubtitles: boolean;
  sessionId: string;
  outputPath: string;
  signal?: AbortSignal;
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
  // 720p/1080p 需要 H.264 Level 3.1+ (avc1.42001f / 4d002a / 640028)，硬件失败时自动回退软件编码
  const candidates = ["avc1.4d002a", "avc1.640028", "avc1.42001f"];
  const accelModes: HardwareAcceleration[] = ["no-preference", "prefer-software"];
  for (const hardwareAcceleration of accelModes) {
    for (const codec of candidates) {
      const cfg: VideoEncoderConfig = {
        codec,
        width,
        height,
        bitrate: width * height >= 1280 * 720 ? 2_500_000 : 1_800_000,
        framerate: 25,
        hardwareAcceleration,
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
  }
  throw new Error(
    "当前桌面 WebView 不支持 H.264 WebCodecs 视频编码（Ubuntu WebKitGTK 环境可能受限，建议使用「素材包 / 剪映草稿」导出或在 Windows 10/11 下直接导出 MP4）"
  );
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) {
    throw new Error("已取消视频导出");
  }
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
  const aacRates = Array.from(new Set([audioBuffer.sampleRate, 48000, 44100]));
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

  throw new Error(
    "当前桌面 WebView 不支持 AAC / Opus WebCodecs 音频编码（Ubuntu WebKitGTK 环境可能受限，建议使用「素材包 / 剪映草稿」导出或在 Windows 10/11 下直接导出 MP4）"
  );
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
    throw new Error(
      "当前运行环境不支持 WebCodecs 视频编码（Windows 10/11 请确认 Edge WebView2 已更新；Ubuntu WebKitGTK 环境建议使用「素材包 / 剪映草稿」导出）"
    );
  }

  let lastReportedTrayPct = -1;
  const report = (stage: string, pct: number) => {
    const rounded = Math.max(0, Math.min(100, Math.round(pct)));
    opts.onProgress?.(stage, rounded);
    if (isTauriRuntime() && rounded !== lastReportedTrayPct) {
      lastReportedTrayPct = rounded;
      void api
        .reportVideoExportProgress(opts.sessionId, rounded, rounded >= 100 ? "done" : "running")
        .catch(() => {});
    }
  };

  throwIfAborted(opts.signal);
  report("正在读取并解码章节音频...", 4);
  const audioResp = await fetch(toAssetUrl(opts.audioPath), { signal: opts.signal });
  if (!audioResp.ok) {
    throw new Error(`读取章节音频失败（HTTP ${audioResp.status}）`);
  }
  const audioRaw = await audioResp.arrayBuffer();
  const audioCtx = new AudioContext();
  let decodedAudio: AudioBuffer;
  try {
    decodedAudio = await audioCtx.decodeAudioData(audioRaw);
  } finally {
    await audioCtx.close().catch(() => {});
  }

  throwIfAborted(opts.signal);
  const durationMs = Math.max(500, Math.round(decodedAudio.duration * 1000));
  const { width, height } = resolveCanvasSize(opts.aspectRatio);

  // 仅保存每个镜头对应的有效图片路径（前向/后向兜底），按镜头切换懒加载单张 ImageBitmap，避免整章图片同时常驻显存
  const sortedShots = [...opts.shots].sort((a, b) => a.shot_index - b.shot_index);
  const resolvedShotPaths: (string | null)[] = sortedShots.map((s) =>
    s.status === "done" && s.image_path ? s.image_path : null
  );
  let lastValidPath: string | null = null;
  for (let i = 0; i < resolvedShotPaths.length; i++) {
    if (resolvedShotPaths[i]) lastValidPath = resolvedShotPaths[i];
    else if (lastValidPath) resolvedShotPaths[i] = lastValidPath;
  }
  let nextValidPath: string | null = null;
  for (let i = resolvedShotPaths.length - 1; i >= 0; i--) {
    if (resolvedShotPaths[i]) nextValidPath = resolvedShotPaths[i];
    else if (nextValidPath) resolvedShotPaths[i] = nextValidPath;
  }

  let shotCursor = 0;
  const findShotPathAt = (ms: number): string | null => {
    if (sortedShots.length === 0) return null;
    while (shotCursor + 1 < sortedShots.length && ms >= sortedShots[shotCursor].end_ms) {
      shotCursor++;
    }
    const sh = sortedShots[shotCursor];
    if (ms >= sh.start_ms && ms < sh.end_ms) {
      return resolvedShotPaths[shotCursor];
    }
    return resolvedShotPaths[resolvedShotPaths.length - 1] ?? null;
  };

  let cueCursor = 0;
  const findSubtitleAt = (ms: number): string => {
    if (!opts.includeSubtitles || opts.cues.length === 0) return "";
    while (cueCursor + 1 < opts.cues.length && ms >= opts.cues[cueCursor].end_ms) {
      cueCursor++;
    }
    const c = opts.cues[cueCursor];
    if (c && ms >= c.start_ms && ms < c.end_ms) {
      return c.text;
    }
    return "";
  };

  // 构建事件驱动帧时间点：始终保留所有镜头切换与字幕起止边界，仅对 2 秒保底关键帧做 40ms 邻近去重，防止吞掉字幕起始点
  const boundarySet = new Set<number>([0]);
  for (const sh of sortedShots) {
    if (sh.start_ms > 0 && sh.start_ms < durationMs) boundarySet.add(sh.start_ms);
  }
  if (opts.includeSubtitles) {
    for (const c of opts.cues) {
      if (c.start_ms > 0 && c.start_ms < durationMs) boundarySet.add(c.start_ms);
      if (c.end_ms > 0 && c.end_ms < durationMs) boundarySet.add(c.end_ms);
    }
  }
  const boundaries = Array.from(boundarySet).sort((a, b) => a - b);
  const mergedSet = new Set<number>(boundaries);
  let bPtr = 0;
  for (let t = 2000; t < durationMs; t += 2000) {
    while (bPtr < boundaries.length && boundaries[bPtr] < t - 40) {
      bPtr++;
    }
    const nearBoundary =
      (bPtr < boundaries.length && Math.abs(boundaries[bPtr] - t) < 40) ||
      (bPtr > 0 && Math.abs(boundaries[bPtr - 1] - t) < 40);
    if (!nearBoundary) {
      mergedSet.add(t);
    }
  }
  const frameTimes = Array.from(mergedSet).sort((a, b) => a - b);

  let videoEncoder: VideoEncoder | null = null;
  let audioEncoder: AudioEncoder | null = null;
  let activeBitmap: ImageBitmap | null = null;
  let activeBitmapPath: string | null = null;
  const brokenPaths = new Set<string>();

  const closeActiveBitmap = () => {
    const bmp = activeBitmap;
    activeBitmap = null;
    activeBitmapPath = null;
    if (bmp) {
      try {
        bmp.close();
      } catch {
        // ignore
      }
    }
  };

  const loadBitmapLazy = async (imgPath: string | null): Promise<ImageBitmap | null> => {
    if (!imgPath || brokenPaths.has(imgPath)) return null;
    if (imgPath === activeBitmapPath) return activeBitmap;
    closeActiveBitmap();
    try {
      const r = await fetch(toAssetUrl(imgPath), { signal: opts.signal });
      if (!r.ok) {
        brokenPaths.add(imgPath);
        return null;
      }
      const blob = await r.blob();
      activeBitmap = await createImageBitmap(blob);
      activeBitmapPath = imgPath;
      return activeBitmap;
    } catch (err) {
      if (opts.signal?.aborted) throw err;
      brokenPaths.add(imgPath);
      return null;
    }
  };

  try {
    const videoConfig = await pickSupportedVideoConfig(width, height);
    const { encoderConfig: audioConfig, muxerCodec, workingBuffer } =
      await pickSupportedAudioConfig(decodedAudio);

    let encodeError: Error | null = null;
    let totalWritten = 0;
    let maxFileSize = 0;
    let writeChain: Promise<void> = Promise.resolve();

    // 使用 StreamTarget + 1 MiB 缓冲块直接流式写入 Rust 托管文件句柄，峰值内存恒定低水位
    const target = new StreamTarget({
      chunked: true,
      chunkSize: 1024 * 1024,
      onData: (data, position) => {
        const copy = data.slice();
        const endPos = position + copy.byteLength;
        if (endPos > maxFileSize) maxFileSize = endPos;
        writeChain = writeChain.then(async () => {
          if (encodeError) return;
          try {
            totalWritten += await api.writeBinaryExportChunk(opts.sessionId, copy, position);
          } catch (err) {
            encodeError = err instanceof Error ? err : new Error(String(err));
          }
        });
      },
    });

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
      fastStart: false,
      firstTimestampBehavior: "offset",
    });

    videoEncoder = new VideoEncoder({
      output: (chunk, meta) => muxer.addVideoChunk(chunk, meta),
      error: (err) => {
        encodeError = err instanceof Error ? err : new Error(String(err));
      },
    });
    videoEncoder.configure(videoConfig);

    audioEncoder = new AudioEncoder({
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

    // 1. 编码视频帧（跳过完全一致画面的冗余重绘）
    report(`正在渲染并编码视频画面（共 ${frameTimes.length} 帧）...`, 14);
    let lastKeyframeMs = -10_000;
    let lastDrawnKey = "\0";
    for (let i = 0; i < frameTimes.length; i++) {
      throwIfAborted(opts.signal);
      if (encodeError) throw encodeError;
      const startMs = frameTimes[i];
      const nextMs = i + 1 < frameTimes.length ? frameTimes[i + 1] : durationMs;
      const durMs = Math.max(16, nextMs - startMs);
      const shotPath = findShotPathAt(startMs);
      const subText = findSubtitleAt(startMs);
      const drawKey = `${shotPath ?? ""}\u001f${subText}`;

      if (drawKey !== lastDrawnKey) {
        const bmp = await loadBitmapLazy(shotPath);
        drawFrameToCanvas(ctx, width, height, bmp, subText, opts.includeSubtitles);
        lastDrawnKey = drawKey;
      }

      const frame = new VideoFrame(canvas, {
        timestamp: startMs * 1000,
        duration: durMs * 1000,
      });
      try {
        const isKey = i === 0 || startMs - lastKeyframeMs >= 4000;
        if (isKey) lastKeyframeMs = startMs;
        videoEncoder.encode(frame, { keyFrame: isKey });
      } finally {
        frame.close();
      }

      while (videoEncoder.encodeQueueSize > 8) {
        throwIfAborted(opts.signal);
        if (encodeError) throw encodeError;
        await new Promise((r) => setTimeout(r, 8));
      }
      if (i % 10 === 0 || i === frameTimes.length - 1) {
        report(
          `正在编码视频画面 (${i + 1}/${frameTimes.length})...`,
          14 + ((i + 1) / frameTimes.length) * 52
        );
        await new Promise((r) => setTimeout(r, 0));
      }
    }

    // 视频编码完成后立刻释放当前分镜图显存
    closeActiveBitmap();

    // 2. 编码音频流（复用单块 Float32Array 缓冲区）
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
    const reusablePlanar = new Float32Array(chunkFrames * chCount);

    for (let offset = 0; offset < totalFrames; offset += chunkFrames) {
      throwIfAborted(opts.signal);
      if (encodeError) throw encodeError;
      const len = Math.min(chunkFrames, totalFrames - offset);
      const planar = len === chunkFrames ? reusablePlanar : new Float32Array(len * chCount);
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
      try {
        audioEncoder.encode(audioData);
      } finally {
        audioData.close();
      }

      while (audioEncoder.encodeQueueSize > 16) {
        throwIfAborted(opts.signal);
        if (encodeError) throw encodeError;
        await new Promise((r) => setTimeout(r, 8));
      }
      if ((offset / chunkFrames) % 24 === 0) {
        report("正在编码音频轨道...", 68 + (offset / Math.max(1, totalFrames)) * 22);
        await new Promise((r) => setTimeout(r, 0));
      }
    }

    report("正在封装并提交 MP4 文件...", 92);
    await videoEncoder.flush();
    await audioEncoder.flush();
    throwIfAborted(opts.signal);
    if (encodeError) throw encodeError;
    muxer.finalize();

    // 等待全部流式写盘完成并原子提交目标文件
    await writeChain;
    throwIfAborted(opts.signal);
    if (encodeError) throw encodeError;
    const finalPath = await api.finishBinaryExportSession(opts.sessionId);

    report("导出完成", 100);
    return {
      outputPath: finalPath,
      bytesWritten: Math.max(maxFileSize, totalWritten),
      durationSec: durationMs / 1000,
      width,
      height,
      framesEncoded: frameTimes.length,
    };
  } finally {
    if (videoEncoder) {
      try {
        if (videoEncoder.state !== "closed") videoEncoder.close();
      } catch {
        // ignore
      }
    }
    if (audioEncoder) {
      try {
        if (audioEncoder.state !== "closed") audioEncoder.close();
      } catch {
        // ignore
      }
    }
    closeActiveBitmap();
  }
}

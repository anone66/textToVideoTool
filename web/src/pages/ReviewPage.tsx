import { useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useShallow } from "zustand/react/shallow";
import {
  AlertTriangle,
  CheckCircle2,
  Eye,
  Film,
  Image as ImageIcon,
  Layers,
  Loader2,
  Maximize2,
  Merge,
  Play,
  RefreshCw,
  Save,
  Scissors,
  Sparkles,
  Subtitles,
  Video,
  Volume2,
  X,
} from "lucide-react";
import { UiSelect, UiSwitch } from "@/components/ui";
import { api, toAssetUrl } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import { usePlaybackStore } from "@/store/usePlaybackStore";
import type {
  Chapter,
  ChapterTimeline,
  Segment,
  ShotGranularity,
  StoryboardShot,
} from "@/types/models";

function formatMs(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(totalSec / 60);
  const s = totalSec % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export function ReviewPage() {
  const {
    activeProject,
    reviewChapterId,
    openReviewChapter,
    playSingle,
    refreshActiveProject,
    bootstrap,
    notify,
  } = useAppStore(
    useShallow((s) => ({
      activeProject: s.activeProject,
      reviewChapterId: s.reviewChapterId,
      openReviewChapter: s.openReviewChapter,
      playSingle: s.playSingle,
      refreshActiveProject: s.refreshActiveProject,
      bootstrap: s.bootstrap,
      notify: s.notify,
    }))
  );
  const { currentPlaybackTrackId, currentPlaybackMs } = usePlaybackStore(
    useShallow((s) => ({
      currentPlaybackTrackId: s.currentPlaybackTrackId,
      currentPlaybackMs: s.currentPlaybackMs,
    }))
  );

  const [viewMode, setViewMode] = useState<"script" | "storyboard">("script");
  const [chapter, setChapter] = useState<Chapter | null>(null);
  const [segments, setSegments] = useState<Segment[]>([]);
  const [timeline, setTimeline] = useState<ChapterTimeline | null>(null);
  const [shots, setShots] = useState<StoryboardShot[]>([]);
  const [selectedShotId, setSelectedShotId] = useState<string | null>(null);
  const [shotDraft, setShotDraft] = useState<StoryboardShot | null>(null);

  const [loading, setLoading] = useState(false);
  const [synthBusyId, setSynthBusyId] = useState<string | null>(null);
  const [visualBusy, setVisualBusy] = useState(false);
  const [redrawBusyId, setRedrawBusyId] = useState<string | null>(null);
  const [videoExporting, setVideoExporting] = useState(false);
  const [videoProgress, setVideoProgress] = useState<{ stage: string; percent: number } | null>(null);
  const [videoBurnSubtitles, setVideoBurnSubtitles] = useState(true);
  const [lightboxUrl, setLightboxUrl] = useState<string | null>(null);
  const [imgBust, setImgBust] = useState(0);
  const [previewMap, setPreviewMap] = useState<Record<string, string>>({});
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const loadSeqRef = useRef(0);
  const videoAbortRef = useRef<AbortController | null>(null);

  useEffect(() => {
    return () => {
      videoAbortRef.current?.abort();
    };
  }, []);

  useEffect(() => {
    if (!lightboxUrl) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setLightboxUrl(null);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [lightboxUrl]);

  const chapters = activeProject?.chapters ?? [];
  const characters = activeProject?.characters ?? [];
  const nonSpecialChars = useMemo(() => characters.filter((c) => !c.is_special), [characters]);
  const charById = useMemo(() => new Map(characters.map((c) => [c.id, c])), [characters]);
  const emotions = bootstrap?.fish_tags?.emotions ?? [];

  const chapterOptions = useMemo(
    () =>
      chapters.map((c) => ({
        value: c.id,
        label: `#${String(c.chapter_index).padStart(3, "0")} ${c.title}`,
      })),
    [chapters]
  );

  const characterOptions = useMemo(
    () =>
      characters.map((c) => ({
        value: c.id,
        label: c.name,
        dotColor: c.color_hex || "#64748b",
      })),
    [characters]
  );

  const emotionOptions = useMemo(
    () => [
      { value: "", label: "自然语气" },
      ...emotions.map((em) => ({ value: em, label: `[${em}]` })),
    ],
    [emotions]
  );

  const vocalIntensityOptions = useMemo(
    () => [
      { value: "", label: "常规朗读" },
      { value: "scream", label: "叫喊爆发" },
      { value: "groan", label: "呻吟喘息" },
      { value: "whisper", label: "轻声耳语" },
    ],
    []
  );

  const loadChapterData = async (cid: string) => {
    const seq = ++loadSeqRef.current;
    setLoading(true);
    try {
      const data = await api.getChapterReviewData(cid);
      if (seq !== loadSeqRef.current) return;
      setChapter(data.chapter);
      setSegments(data.segments);
      setTimeline(data.timeline);
      setShots(data.shots);
      setPreviewMap({});
      if (data.shots.length > 0) {
        const keep = data.shots.find((s) => s.id === selectedShotId) ?? data.shots[0];
        setSelectedShotId(keep.id);
        setShotDraft(keep);
      } else {
        setSelectedShotId(null);
        setShotDraft(null);
      }
    } catch (err) {
      if (seq !== loadSeqRef.current) return;
      notify("error", `加载审校数据失败：${String(err)}`);
    } finally {
      if (seq === loadSeqRef.current) {
        setLoading(false);
      }
    }
  };

  useEffect(() => {
    if (!reviewChapterId) return;
    void loadChapterData(reviewChapterId);
  }, [reviewChapterId]);

  const isShotDraftDirty = useMemo(() => {
    if (!shotDraft) return false;
    const saved = shots.find((s) => s.id === shotDraft.id);
    if (!saved) return false;
    return (
      saved.visual_prompt !== shotDraft.visual_prompt ||
      saved.location !== shotDraft.location ||
      saved.time_weather !== shotDraft.time_weather ||
      saved.shot_type !== shotDraft.shot_type ||
      saved.scene_id !== shotDraft.scene_id ||
      saved.use_prev_scene_ref !== shotDraft.use_prev_scene_ref ||
      saved.character_ids.join(",") !== shotDraft.character_ids.join(",")
    );
  }, [shotDraft, shots]);

  // 边听边看同步：当底部播放器正在播放当前章节成品音频时，自动切换到当前时间点对应的分镜与字幕（不覆盖未保存编辑）
  const isPlayingCurrentChapter = Boolean(
    chapter && currentPlaybackTrackId === `chapter_preview:${chapter.id}`
  );
  const playingCue = useMemo(() => {
    if (!isPlayingCurrentChapter || !timeline) return null;
    return (
      timeline.cues.find(
        (c) => currentPlaybackMs >= c.start_ms && currentPlaybackMs <= c.end_ms
      ) ?? null
    );
  }, [isPlayingCurrentChapter, timeline, currentPlaybackMs]);

  useEffect(() => {
    if (!isPlayingCurrentChapter || shots.length === 0 || isShotDraftDirty) return;
    const hit = shots.find(
      (s) => currentPlaybackMs >= s.start_ms && currentPlaybackMs < s.end_ms
    );
    if (hit && hit.id !== selectedShotId) {
      setSelectedShotId(hit.id);
      setShotDraft(hit);
    }
  }, [isPlayingCurrentChapter, currentPlaybackMs, shots, selectedShotId, isShotDraftDirty]);

  const segToShotMap = useMemo(() => {
    const m = new Map<string, { shot: StoryboardShot; isFirstInShot: boolean }>();
    for (const sh of shots) {
      sh.segment_ids.forEach((sid, idx) => {
        m.set(sid, { shot: sh, isFirstInShot: idx === 0 });
      });
    }
    return m;
  }, [shots]);

  const rowVirtualizer = useVirtualizer({
    count: segments.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => 136,
    overscan: 8,
  });

  if (!activeProject) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
        请先打开项目并选择章节进入剧本审校。
      </div>
    );
  }

  const patchSegment = async (seg: Segment, patch: Partial<Segment>) => {
    const next: Segment = { ...seg, ...patch, edited_by_user: true };
    setSegments((prev) => prev.map((s) => (s.id === seg.id ? next : s)));
    try {
      await api.updateSegment(next);
    } catch (err) {
      setSegments((prev) => prev.map((s) => (s.id === seg.id ? seg : s)));
      notify("error", `保存片段修改失败：${String(err)}`);
    }
  };

  const handlePreviewFish = async (seg: Segment) => {
    try {
      const payload = await api.previewRenderedSegment(seg);
      if (!payload.is_speakable) {
        setPreviewMap((m) => ({ ...m, [seg.id]: "（本句无可朗读内容）" }));
        return;
      }
      const metaParts: string[] = [];
      if (payload.effective_model) metaParts.push(`模型:${payload.effective_model}`);
      if (typeof payload.effective_temperature === "number") {
        metaParts.push(`temp:${payload.effective_temperature.toFixed(2)}`);
      }
      if (typeof payload.effective_speed === "number") {
        metaParts.push(`speed:${payload.effective_speed.toFixed(2)}x`);
      }
      if (payload.effective_normalize === false) {
        metaParts.push("normalize:关");
      }
      const metaSuffix = metaParts.length > 0 ? `  [${metaParts.join(" · ")}]` : "";
      setPreviewMap((m) => ({
        ...m,
        [seg.id]: `${payload.text}${metaSuffix}`,
      }));
    } catch (err) {
      notify("error", `预览失败：${String(err)}`);
    }
  };

  const handleTrySpeak = async (seg: Segment) => {
    setSynthBusyId(seg.id);
    try {
      const audioPath = await api.synthesizeSingleSegment(seg);
      const speakerName = charById.get(seg.speaker_id)?.name ?? seg.speaker_id;
      playSingle({
        id: seg.id,
        title: `${speakerName}：${seg.raw_text.slice(0, 24)}`,
        subtitle: "单句即时试听",
        path: audioPath,
      });
    } catch (err) {
      notify("error", `单句合成试听失败：${String(err)}`);
    } finally {
      setSynthBusyId(null);
    }
  };

  const handlePlayWholeChapter = () => {
    if (!chapter || !chapter.export_path) {
      notify("warning", "本章尚未合成成品音频，无法边听边看预览");
      return;
    }
    playSingle({
      id: `chapter_preview:${chapter.id}`,
      title: `${String(chapter.chapter_index).padStart(3, "0")} ${chapter.title}`,
      subtitle: "整章边听边看预览",
      path: chapter.export_path,
    });
  };

  const handleExportSubtitles = async () => {
    if (!reviewChapterId) return;
    try {
      const res = await api.exportChapterSubtitles(reviewChapterId);
      notify(
        "success",
        `已重新生成本章字幕（共 ${res.cues_count} 条）${res.srt_path ? ` · ${res.srt_path}` : ""}`
      );
      await loadChapterData(reviewChapterId);
    } catch (err) {
      notify("error", `导出字幕失败：${String(err)}`);
    }
  };

  const handlePlanStoryboard = async (forceReplan: boolean) => {
    if (!reviewChapterId) return;
    setVisualBusy(true);
    try {
      const planned = await api.planChapterStoryboard(reviewChapterId, forceReplan);
      setShots(planned);
      if (planned.length > 0) {
        setSelectedShotId(planned[0].id);
        setShotDraft(planned[0]);
      }
      setViewMode("storyboard");
      await refreshActiveProject();
      notify("success", `上下文分镜规划完成，共生成 ${planned.length} 个镜头`);
    } catch (err) {
      notify("error", `分镜规划失败：${String(err)}`);
    } finally {
      setVisualBusy(false);
    }
  };

  const handleRunChapterVisuals = async () => {
    if (!reviewChapterId) return;
    setVisualBusy(true);
    try {
      const summary = await api.runChapterVisuals(reviewChapterId, false, false);
      setImgBust((v) => v + 1);
      await loadChapterData(reviewChapterId);
      await refreshActiveProject();
      notify(
        summary.failed_shots > 0 ? "warning" : "success",
        `本章分镜出图完成：成功 ${summary.done_shots}/${summary.total_shots}（缓存复用 ${summary.cached_hits}，失败跳过 ${summary.failed_shots}）`
      );
    } catch (err) {
      notify("error", `章节生图失败：${String(err)}`);
    } finally {
      setVisualBusy(false);
    }
  };

  const handleSaveShotDraft = async () => {
    if (!shotDraft) return;
    try {
      const saved = await api.updateStoryboardShot(shotDraft);
      setShots((prev) => prev.map((s) => (s.id === saved.id ? saved : s)));
      setShotDraft(saved);
      notify("success", `已保存镜头 #${saved.shot_index + 1} 的修改`);
    } catch (err) {
      notify("error", `保存分镜修改失败：${String(err)}`);
    }
  };

  const handleRedrawShot = async () => {
    if (!reviewChapterId || !shotDraft) return;
    setRedrawBusyId(shotDraft.id);
    try {
      await api.updateStoryboardShot(shotDraft);
      const updated = await api.generateSingleShotImage(reviewChapterId, shotDraft.id, true);
      setShots((prev) => prev.map((s) => (s.id === updated.id ? updated : s)));
      setShotDraft(updated);
      setImgBust((v) => v + 1);
      notify("success", `镜头 #${updated.shot_index + 1} 重绘完成`);
    } catch (err) {
      notify("error", `镜头重绘失败：${String(err)}`);
      await loadChapterData(reviewChapterId);
    } finally {
      setRedrawBusyId(null);
    }
  };

  const handleSplitShot = async (shotId: string, splitBeforeSegId: string) => {
    if (!reviewChapterId) return;
    try {
      const next = await api.splitStoryboardShot(reviewChapterId, shotId, splitBeforeSegId);
      setShots(next);
      const newly = next.find((s) => s.segment_ids.includes(splitBeforeSegId)) ?? next[0];
      if (newly) {
        setSelectedShotId(newly.id);
        setShotDraft(newly);
      }
      notify("success", `已拆分为独立镜头，当前共 ${next.length} 镜`);
    } catch (err) {
      notify("error", `拆分镜头失败：${String(err)}`);
    }
  };

  const handleMergeWithNext = async () => {
    if (!reviewChapterId || !shotDraft) return;
    const idx = shots.findIndex((s) => s.id === shotDraft.id);
    if (idx < 0 || idx + 1 >= shots.length) return;
    try {
      const next = await api.mergeStoryboardShots(reviewChapterId, shotDraft.id, shots[idx + 1].id);
      setShots(next);
      const merged = next[idx] ?? next[0];
      if (merged) {
        setSelectedShotId(merged.id);
        setShotDraft(merged);
      }
      notify("success", `已合并相邻镜头，当前共 ${next.length} 镜`);
    } catch (err) {
      notify("error", `合并镜头失败：${String(err)}`);
    }
  };

  const toggleShotCharacter = (cid: string) => {
    if (!shotDraft) return;
    const exists = shotDraft.character_ids.includes(cid);
    if (exists) {
      setShotDraft({
        ...shotDraft,
        character_ids: shotDraft.character_ids.filter((id) => id !== cid),
      });
    } else {
      if (shotDraft.character_ids.length >= 3) {
        notify("warning", "单镜头最多绑定 3 个主出场角色定妆参考图");
        return;
      }
      setShotDraft({
        ...shotDraft,
        character_ids: [...shotDraft.character_ids, cid],
      });
    }
  };

  const handleChangeGranularity = async (nextGran: ShotGranularity) => {
    if (!activeProject) return;
    try {
      await api.updateBook({ ...activeProject.book, shot_granularity: nextGran });
      await refreshActiveProject();
      notify("info", "已切换分镜策略，点击「重新规划分镜」即可按新策略重排本章分镜");
    } catch (err) {
      notify("error", `保存分镜策略失败：${String(err)}`);
    }
  };

  const handleMarkReviewed = async () => {
    if (!reviewChapterId) return;
    try {
      await api.markChapterReviewed(reviewChapterId);
      await refreshActiveProject();
      notify("success", "本章已标记为「已审校」，可进入合成队列生成音频");
    } catch (err) {
      notify("error", `标记失败：${String(err)}`);
    }
  };

  const handleExportVideo = async () => {
    if (!chapter || !chapter.export_path) {
      notify("warning", "请先完成本章音频合成后再导出视频");
      return;
    }
    const safeTitle = chapter.title.replace(/[\\/:*?"<>|]/g, "_").trim() || "chapter";
    const defaultName = `${String(chapter.chapter_index).padStart(3, "0")}_${safeTitle}.mp4`;
    const session = await api.openVideoExportSession(defaultName);
    if (!session) return;

    const controller = new AbortController();
    videoAbortRef.current = controller;
    setVideoExporting(true);
    setVideoProgress({ stage: "正在准备导出...", percent: 2 });
    try {
      const { exportChapterToMp4 } = await import("@/lib/videoExporter");
      const res = await exportChapterToMp4({
        audioPath: chapter.export_path,
        shots,
        cues: timeline?.cues ?? [],
        aspectRatio: activeProject.book.aspect_ratio || "16:9",
        includeSubtitles: videoBurnSubtitles,
        sessionId: session.session_id,
        outputPath: session.output_path,
        signal: controller.signal,
        onProgress: (stage, percent) => setVideoProgress({ stage, percent }),
      });
      const sizeMb = (res.bytesWritten / 1024 / 1024).toFixed(2);
      notify(
        "success",
        `已导出视频（${res.width}×${res.height} · ${sizeMb} MB · ${res.framesEncoded} 帧）：${res.outputPath}`
      );
    } catch (err) {
      await api.abortBinaryExportSession(session.session_id).catch(() => {});
      if (controller.signal.aborted) {
        notify("info", "已取消 MP4 视频导出");
      } else {
        notify("error", `导出 MP4 视频失败：${String(err)}`);
      }
    } finally {
      if (videoAbortRef.current === controller) {
        videoAbortRef.current = null;
      }
      setVideoExporting(false);
      setTimeout(() => setVideoProgress(null), 2500);
    }
  };

  const selectedShotIdx = shotDraft ? shots.findIndex((s) => s.id === shotDraft.id) : -1;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* 顶栏 */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--nv-border)] px-6 py-3">
        <div className="flex flex-wrap items-center gap-3">
          <h1 className="text-base font-semibold">剧本与分镜审校</h1>
          <UiSelect
            value={reviewChapterId ?? ""}
            onValueChange={(v) => openReviewChapter(v)}
            options={chapterOptions}
            placeholder="选择审校章节..."
            size="sm"
            className="w-60"
          />
          <div className="flex items-center gap-1 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] p-0.5">
            <button
              onClick={() => setViewMode("script")}
              className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                viewMode === "script"
                  ? "bg-[var(--nv-surface)] text-[var(--nv-primary)] shadow-xs"
                  : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
              }`}
            >
              <Layers className="h-3.5 w-3.5" />
              配音剧本 ({segments.length})
            </button>
            <button
              onClick={() => setViewMode("storyboard")}
              className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                viewMode === "storyboard"
                  ? "bg-[var(--nv-surface)] text-[var(--nv-primary)] shadow-xs"
                  : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
              }`}
            >
              <Film className="h-3.5 w-3.5" />
              分镜与画面 ({shots.length})
            </button>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {chapter?.export_path && (
            <>
              <button
                onClick={handlePlayWholeChapter}
                className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-border)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)]"
              >
                <Play className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
                边听边看
              </button>
              <button
                onClick={handleExportVideo}
                disabled={videoExporting}
                title="将本章成品音频 + 分镜画面 + 独立底部字幕直接合成为标准 MP4 视频（内置 WebCodecs，无需 FFmpeg）"
                className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-primary)]/40 bg-[var(--nv-primary-soft)]/50 px-3 py-1.5 text-xs font-medium text-[var(--nv-primary)] transition hover:bg-[var(--nv-primary)] hover:text-white disabled:opacity-50"
              >
                {videoExporting ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Video className="h-3.5 w-3.5" />
                )}
                {videoExporting
                  ? `导出中 ${videoProgress?.percent ?? 0}%`
                  : "导出 MP4 视频"}
              </button>
              <label
                className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-2.5 py-1.5 text-[11px] text-[var(--nv-text-muted)] cursor-pointer select-none"
                title="导出视频时在画面下方独立字幕区烧录同步字幕（不遮挡图片）"
              >
                <input
                  type="checkbox"
                  checked={videoBurnSubtitles}
                  onChange={(e) => setVideoBurnSubtitles(e.target.checked)}
                  className="accent-[var(--nv-primary)]"
                />
                <span>带字幕</span>
              </label>
            </>
          )}
          <button
            onClick={handleExportSubtitles}
            disabled={!timeline}
            title="按当前字幕设置重新导出本章 .srt / .lrc"
            className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-border)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)] disabled:opacity-40"
          >
            <Subtitles className="h-3.5 w-3.5" />
            导出字幕
          </button>
          {viewMode === "storyboard" && (
            <>
              <UiSelect
                size="xs"
                className="w-44"
                value={activeProject.book.shot_granularity || "on_demand"}
                onValueChange={(v) => void handleChangeGranularity(v as ShotGranularity)}
                options={[
                  {
                    value: "on_demand",
                    label: "全文按需分镜（推荐）",
                    description: "通读全章统筹换景与名场面，每章至少 1 镜（通常 3~10 镜）",
                  },
                  {
                    value: "smart",
                    label: "紧凑动态漫分镜",
                    description: "约每 6~15 秒或动作推进切一镜，节奏更密",
                  },
                  {
                    value: "paragraph",
                    label: "按自然段一图",
                    description: "每个自然段生成一张画面",
                  },
                  {
                    value: "segment",
                    label: "严格每句一图",
                    description: "每条台词/旁白单独出图",
                  },
                ]}
              />
              <button
                onClick={() => handlePlanStoryboard(shots.length > 0)}
                disabled={visualBusy || segments.length === 0}
                className="inline-flex items-center gap-1 rounded-xl border border-[var(--nv-border)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)] disabled:opacity-40"
              >
                {visualBusy ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Sparkles className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
                )}
                {shots.length > 0 ? "重新规划分镜" : "规划分镜"}
              </button>
              <button
                onClick={handleRunChapterVisuals}
                disabled={visualBusy || segments.length === 0}
                className="inline-flex items-center gap-1 rounded-xl bg-[var(--nv-primary)] px-3.5 py-1.5 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)] disabled:opacity-40"
              >
                {visualBusy ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <ImageIcon className="h-3.5 w-3.5" />
                )}
                批量生图
              </button>
            </>
          )}
          {viewMode === "script" && (
            <button
              onClick={handleMarkReviewed}
              disabled={!reviewChapterId}
              className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-3.5 py-1.5 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)] disabled:opacity-40"
            >
              <CheckCircle2 className="h-3.5 w-3.5" />
              确认本章审校完成
            </button>
          )}
        </div>
      </div>

      {/* 主体内容 */}
      {videoProgress && (
        <div className="flex items-center gap-3 border-b border-[var(--nv-border)] bg-[var(--nv-primary-soft)]/40 px-6 py-2 text-xs">
          <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-[var(--nv-primary)]" />
          <span className="font-medium text-[var(--nv-primary)]">{videoProgress.stage}</span>
          <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-[var(--nv-border)]">
            <div
              className="h-full rounded-full bg-[var(--nv-primary)] transition-all duration-200"
              style={{ width: `${videoProgress.percent}%` }}
            />
          </div>
          <span className="tabular-nums font-mono text-[11px] text-[var(--nv-text-muted)]">
            {videoProgress.percent}%
          </span>
        </div>
      )}
      {loading ? (
        <div className="flex flex-1 items-center justify-center text-sm text-[var(--nv-text-muted)]">
          正在加载章节数据...
        </div>
      ) : segments.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 text-sm text-[var(--nv-text-muted)]">
          <Sparkles className="h-6 w-6 text-[var(--nv-primary)]" />
          本章尚未执行标注切分，请先在「章节管理」中运行标注。
        </div>
      ) : viewMode === "script" ? (
        <div ref={scrollRef} className="flex-1 overflow-y-auto px-6 py-4">
          <div
            style={{
              height: `${rowVirtualizer.getTotalSize()}px`,
              width: "100%",
              position: "relative",
            }}
          >
            {rowVirtualizer.getVirtualItems().map((vRow) => {
              const seg = segments[vRow.index];
              const speaker = charById.get(seg.speaker_id);
              const barColor = speaker?.color_hex ?? "#64748b";
              const isBusy = synthBusyId === seg.id;

              return (
                <div
                  key={seg.id}
                  data-index={vRow.index}
                  ref={rowVirtualizer.measureElement}
                  style={{
                    position: "absolute",
                    top: 0,
                    left: 0,
                    width: "100%",
                    transform: `translateY(${vRow.start}px)`,
                  }}
                  className="pb-2.5"
                >
                  <div className="flex overflow-hidden rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] transition hover:border-[var(--nv-primary)]/50">
                    <div className="w-1.5 shrink-0" style={{ backgroundColor: barColor }} />
                    <div className="flex-1 space-y-2 p-3.5">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-mono text-[11px] text-[var(--nv-text-muted)]">
                          #{seg.seq_order}
                        </span>
                        <UiSelect
                          value={seg.speaker_id}
                          onValueChange={(v) => patchSegment(seg, { speaker_id: v })}
                          options={characterOptions}
                          size="xs"
                          surface="surface"
                          className="min-w-[108px] max-w-[160px]"
                        />
                        <UiSelect
                          value={seg.emotion}
                          onValueChange={(v) => patchSegment(seg, { emotion: v })}
                          options={emotionOptions}
                          size="xs"
                          surface="surface"
                          className="min-w-[96px]"
                        />
                        <UiSelect
                          value={seg.vocal_intensity ?? ""}
                          onValueChange={(v) => patchSegment(seg, { vocal_intensity: v })}
                          options={vocalIntensityOptions}
                          size="xs"
                          surface="surface"
                          className="min-w-[88px]"
                        />
                        <input
                          defaultValue={seg.direction}
                          onBlur={(e) => {
                            if (e.target.value !== seg.direction) {
                              patchSegment(seg, { direction: e.target.value });
                            }
                          }}
                          placeholder="中文演绎指令（如：压低声音冷笑）"
                          className="w-48 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1 text-xs outline-none focus:border-[var(--nv-primary)]"
                        />
                        <label className="flex items-center gap-1 text-[11px] text-[var(--nv-text-muted)]">
                          停顿
                          <input
                            type="number"
                            defaultValue={seg.pause_after_ms}
                            step={50}
                            min={0}
                            max={3000}
                            onBlur={(e) => {
                              const nextVal = Number(e.target.value) || 0;
                              if (nextVal !== seg.pause_after_ms) {
                                void patchSegment(seg, { pause_after_ms: nextVal });
                              }
                            }}
                            className="w-16 rounded-md border border-[var(--nv-border)] bg-[var(--nv-surface)] px-1.5 py-0.5 text-xs tabular-nums"
                          />
                          ms
                        </label>

                        <div className="ml-auto flex items-center gap-1.5">
                          <button
                            onClick={() => handlePreviewFish(seg)}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--nv-border)] px-2 py-1 text-[11px] text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                          >
                            <Eye className="h-3 w-3" />
                            渲染预览
                          </button>
                          <button
                            onClick={() => handleTrySpeak(seg)}
                            disabled={isBusy}
                            className="inline-flex items-center gap-1 rounded-lg bg-[var(--nv-primary-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white disabled:opacity-50"
                          >
                            {isBusy ? (
                              <Volume2 className="h-3 w-3 animate-pulse" />
                            ) : (
                              <Play className="h-3 w-3" />
                            )}
                            {isBusy ? "合成中..." : "试听"}
                          </button>
                        </div>
                      </div>

                      <p className="text-sm leading-relaxed">{seg.raw_text}</p>

                      {(seg.vocal_intensity === "scream" ||
                        seg.vocal_intensity === "groan" ||
                        (seg.tts_script && seg.tts_script.trim().length > 0)) && (
                        <div className="flex items-center gap-2 rounded-lg border border-amber-500/30 bg-amber-500/5 px-2.5 py-1.5">
                          <span className="shrink-0 text-[11px] font-medium text-amber-600 dark:text-amber-400">
                            TTS 演绎脚本
                          </span>
                          <input
                            key={`${seg.id}-script-${seg.tts_script ?? ""}`}
                            defaultValue={seg.tts_script ?? ""}
                            onBlur={(e) => {
                              const nextVal = e.target.value.trim();
                              if (nextVal !== (seg.tts_script ?? "")) {
                                patchSegment(seg, { tts_script: nextVal });
                              }
                            }}
                            placeholder="仅驱动发声（不影响字幕原文），如：[screaming] 啊——！[gasping] 呃啊——！"
                            className="flex-1 bg-transparent font-mono text-xs text-[var(--nv-text)] outline-none placeholder:text-[var(--nv-text-muted)]/70"
                          />
                        </div>
                      )}

                      {previewMap[seg.id] && (
                        <div className="rounded-lg bg-[var(--nv-canvas)] px-3 py-1.5 font-mono text-xs text-[var(--nv-primary)]">
                          Fish 最终请求文本：{previewMap[seg.id]}
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      ) : shots.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-3 text-sm text-[var(--nv-text-muted)]">
          <Film className="h-8 w-8 text-[var(--nv-primary)] opacity-60" />
          <p>本章尚未生成分镜脚本。点击右上角「规划分镜」让 LLM 结合上下文和角色表规划镜头。</p>
          <button
            onClick={() => handlePlanStoryboard(false)}
            disabled={visualBusy}
            className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)]"
          >
            {visualBusy ? <Loader2 className="h-4 w-4 animate-spin" /> : <Sparkles className="h-4 w-4" />}
            立即规划本章分镜
          </button>
        </div>
      ) : (
        /* 分镜与画面联动视图 */
        <div className="grid min-h-0 flex-1 grid-cols-1 lg:grid-cols-[1fr_460px] divide-x divide-[var(--nv-border)] overflow-hidden">
          {/* 左栏：分镜导航条 + 句段映射流 */}
          <div className="flex flex-col overflow-hidden">
            <div className="flex items-center gap-2 overflow-x-auto border-b border-[var(--nv-border)] bg-[var(--nv-canvas)]/60 px-4 py-2.5">
              {shots.map((sh) => {
                const active = sh.id === selectedShotId;
                return (
                  <button
                    key={sh.id}
                    onClick={() => {
                      setSelectedShotId(sh.id);
                      setShotDraft(sh);
                    }}
                    className={`flex shrink-0 items-center gap-1.5 rounded-xl border px-2.5 py-1 text-xs transition ${
                      active
                        ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)] font-semibold"
                        : "border-[var(--nv-border)] bg-[var(--nv-surface)] text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)]/50"
                    }`}
                  >
                    <span>#{sh.shot_index + 1}</span>
                    <span className="text-[10px] opacity-75">{sh.scene_id}</span>
                    <span
                      className={`h-2 w-2 rounded-full ${
                        sh.status === "done"
                          ? "bg-emerald-500"
                          : sh.status === "failed"
                            ? "bg-red-500"
                            : "bg-slate-400"
                      }`}
                    />
                  </button>
                );
              })}
            </div>

            <div className="flex-1 overflow-y-auto p-4 space-y-2">
              {segments.map((seg) => {
                const info = segToShotMap.get(seg.id);
                const sh = info?.shot;
                const isSelectedShot = sh?.id === selectedShotId;
                const isPlayingSeg = playingCue?.segment_id === seg.id;
                const speaker = charById.get(seg.speaker_id);
                return (
                  <div
                    key={seg.id}
                    onClick={() => {
                      if (sh) {
                        setSelectedShotId(sh.id);
                        setShotDraft(sh);
                      }
                    }}
                    className={`cursor-pointer rounded-xl border p-3 transition ${
                      isPlayingSeg
                        ? "border-emerald-500 bg-emerald-500/8"
                        : isSelectedShot
                          ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)]/35"
                          : "border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] hover:border-[var(--nv-primary)]/40"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2 text-[11px]">
                      <div className="flex items-center gap-2">
                        {sh && (
                          <span className="rounded-md bg-[var(--nv-primary-soft)] px-1.5 py-0.5 font-mono font-semibold text-[var(--nv-primary)]">
                            镜头 #{sh.shot_index + 1} · {sh.scene_id}
                          </span>
                        )}
                        <span className="font-medium text-[var(--nv-text-muted)]">
                          {speaker?.name ?? seg.speaker_id}
                        </span>
                      </div>
                      {sh && !info?.isFirstInShot && (
                        <button
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleSplitShot(sh.id, seg.id);
                          }}
                          title="从本句开始拆分成一个新分镜镜头"
                          className="inline-flex items-center gap-1 rounded-md border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2 py-0.5 text-[10px] text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)]"
                        >
                          <Scissors className="h-3 w-3" />
                          此处拆镜
                        </button>
                      )}
                    </div>
                    <p className="mt-1.5 text-sm leading-relaxed">{seg.raw_text}</p>
                  </div>
                );
              })}
            </div>
          </div>

          {/* 右栏：选中分镜预览与精修编辑器 */}
          {shotDraft && (
            <div className="flex flex-col overflow-y-auto bg-[var(--nv-surface-elevated)] p-5 space-y-4">
              <div className="flex items-center justify-between gap-2">
                <div>
                  <h3 className="text-sm font-semibold">
                    镜头 #{shotDraft.shot_index + 1} · {shotDraft.scene_id}
                  </h3>
                  <p className="text-[11px] tabular-nums text-[var(--nv-text-muted)]">
                    时间区间 {formatMs(shotDraft.start_ms)} ~ {formatMs(shotDraft.end_ms)} · 覆盖{" "}
                    {shotDraft.segment_ids.length} 句
                  </p>
                </div>
                <div className="flex items-center gap-1.5">
                  {selectedShotIdx >= 0 && selectedShotIdx + 1 < shots.length && (
                    <button
                      onClick={handleMergeWithNext}
                      title="与下一镜头合并"
                      className="inline-flex items-center gap-1 rounded-lg border border-[var(--nv-border)] px-2.5 py-1.5 text-xs hover:border-[var(--nv-primary)]"
                    >
                      <Merge className="h-3.5 w-3.5" />
                      合并下镜
                    </button>
                  )}
                  <button
                    onClick={handleRedrawShot}
                    disabled={redrawBusyId !== null}
                    className="inline-flex items-center gap-1 rounded-lg bg-[var(--nv-primary)] px-3 py-1.5 text-xs font-medium text-white hover:bg-[var(--nv-primary-hover)] disabled:opacity-50"
                  >
                    {redrawBusyId === shotDraft.id ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : (
                      <RefreshCw className="h-3.5 w-3.5" />
                    )}
                    单镜重绘
                  </button>
                </div>
              </div>

              {/* 画面预览框（禁止 flex 压缩裁切，独立底部字幕区绝不遮挡画面） */}
              <div className="shrink-0 overflow-hidden rounded-2xl border border-[var(--nv-border)] bg-[#0b0e14]">
                <div
                  className={`relative flex w-full items-center justify-center bg-[#0b0e14] ${
                    activeProject.book.aspect_ratio === "9:16"
                      ? "h-[360px]"
                      : activeProject.book.aspect_ratio === "1:1"
                        ? "h-[340px]"
                        : activeProject.book.aspect_ratio === "4:3"
                          ? "aspect-[4/3] max-h-[340px]"
                          : "aspect-video"
                  }`}
                >
                  {shotDraft.image_path && shotDraft.status === "done" ? (
                    <>
                      <img
                        src={toAssetUrl(shotDraft.image_path, `${imgBust}_${shotDraft.updated_at}`)}
                        alt={`镜头 ${shotDraft.shot_index + 1}`}
                        onClick={() =>
                          setLightboxUrl(
                            toAssetUrl(shotDraft.image_path, `${imgBust}_${shotDraft.updated_at}`)
                          )
                        }
                        title="点击放大查看原图"
                        className="h-full w-full cursor-zoom-in object-contain"
                      />
                      <button
                        type="button"
                        onClick={() =>
                          setLightboxUrl(
                            toAssetUrl(shotDraft.image_path, `${imgBust}_${shotDraft.updated_at}`)
                          )
                        }
                        title="查看大图"
                        className="absolute right-2.5 top-2.5 rounded-lg bg-black/55 p-1.5 text-white/85 backdrop-blur-xs transition hover:bg-black/80 hover:text-white"
                      >
                        <Maximize2 className="h-3.5 w-3.5" />
                      </button>
                    </>
                  ) : (
                    <div className="flex flex-col items-center gap-2 px-4 text-center text-xs text-slate-400">
                      <ImageIcon className="h-8 w-8 opacity-40" />
                      <span>
                        {shotDraft.status === "failed"
                          ? "生图失败（已跳过，可修改提示词后点「单镜重绘」）"
                          : "尚未生成画面"}
                      </span>
                    </div>
                  )}
                </div>

                {/* 独立底部字幕栏：位于图片正下方，绝不遮挡画面 */}
                <div className="flex min-h-[44px] items-center justify-center border-t border-white/10 bg-[#11141c] px-4 py-2 text-center text-xs leading-relaxed">
                  {playingCue ? (
                    <span className="font-medium text-slate-100">{playingCue.text}</span>
                  ) : (
                    <span className="text-[11px] text-slate-500">
                      {isPlayingCurrentChapter
                        ? "（停顿 / 过渡中）"
                        : "点击顶部「边听边看」同步播放音频与实时字幕"}
                    </span>
                  )}
                </div>
              </div>

              {shotDraft.error_message && (
                <div className="flex items-start gap-2 rounded-xl border border-red-500/30 bg-red-500/8 p-3 text-xs text-[var(--nv-danger)]">
                  <AlertTriangle className="h-4 w-4 shrink-0 mt-0.5" />
                  <span className="break-all">{shotDraft.error_message}</span>
                </div>
              )}

              <div className="grid grid-cols-2 gap-3 text-xs">
                <label className="space-y-1">
                  <span className="font-medium text-[var(--nv-text-muted)]">场景组 scene_id</span>
                  <input
                    value={shotDraft.scene_id}
                    onChange={(e) => setShotDraft({ ...shotDraft, scene_id: e.target.value })}
                    className="w-full rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1.5"
                  />
                </label>
                <label className="space-y-1">
                  <span className="font-medium text-[var(--nv-text-muted)]">景别与机位</span>
                  <input
                    value={shotDraft.shot_type}
                    onChange={(e) => setShotDraft({ ...shotDraft, shot_type: e.target.value })}
                    className="w-full rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1.5"
                  />
                </label>
                <label className="space-y-1">
                  <span className="font-medium text-[var(--nv-text-muted)]">场景地点</span>
                  <input
                    value={shotDraft.location}
                    onChange={(e) => setShotDraft({ ...shotDraft, location: e.target.value })}
                    className="w-full rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1.5"
                  />
                </label>
                <label className="space-y-1">
                  <span className="font-medium text-[var(--nv-text-muted)]">时间/天气/光照</span>
                  <input
                    value={shotDraft.time_weather}
                    onChange={(e) => setShotDraft({ ...shotDraft, time_weather: e.target.value })}
                    className="w-full rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1.5"
                  />
                </label>
              </div>

              <div className="space-y-1.5 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  出场角色参考图（最多 3 个，自动挂载定妆照；纯景镜头可不选）
                </span>
                <div className="flex flex-wrap gap-1.5">
                  {nonSpecialChars.map((c) => {
                    const active = shotDraft.character_ids.includes(c.id);
                    return (
                      <button
                        key={c.id}
                        type="button"
                        onClick={() => toggleShotCharacter(c.id)}
                        className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-1 text-[11px] transition ${
                          active
                            ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)] font-medium"
                            : "border-[var(--nv-border)] bg-[var(--nv-surface)] text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)]/40"
                        }`}
                      >
                        <span>{c.name}</span>
                        {c.ref_image_path && (
                          <span className="h-1.5 w-1.5 rounded-full bg-emerald-500" title="已有固定定妆照" />
                        )}
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="flex items-center justify-between rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-xs">
                <span>同场景沿用上一张分镜图作环境参考</span>
                <UiSwitch
                  checked={shotDraft.use_prev_scene_ref}
                  onCheckedChange={(checked) =>
                    setShotDraft({ ...shotDraft, use_prev_scene_ref: checked })
                  }
                />
              </div>

              <label className="space-y-1 text-xs">
                <span className="font-medium text-[var(--nv-text-muted)]">
                  画面分镜提示词（visual_prompt）
                </span>
                <textarea
                  rows={5}
                  value={shotDraft.visual_prompt}
                  onChange={(e) => setShotDraft({ ...shotDraft, visual_prompt: e.target.value })}
                  className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-xs leading-relaxed outline-none focus:border-[var(--nv-primary)]"
                />
              </label>

              <button
                onClick={handleSaveShotDraft}
                className="inline-flex items-center justify-center gap-1.5 rounded-xl border border-[var(--nv-primary)] py-2 text-xs font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white"
              >
                <Save className="h-3.5 w-3.5" />
                保存分镜修改
              </button>
            </div>
          )}
        </div>
      )}

      {/* 大图预览灯箱 */}
      {lightboxUrl && (
        <div
          onClick={() => setLightboxUrl(null)}
          className="fixed inset-0 z-[90] flex items-center justify-center bg-black/85 p-6 backdrop-blur-xs"
        >
          <button
            type="button"
            onClick={() => setLightboxUrl(null)}
            className="absolute right-5 top-5 rounded-full bg-white/15 p-2 text-white hover:bg-white/25"
            title="关闭预览"
          >
            <X className="h-5 w-5" />
          </button>
          <img
            src={lightboxUrl}
            alt="分镜原图预览"
            onClick={(e) => e.stopPropagation()}
            className="max-h-full max-w-full rounded-xl object-contain shadow-2xl"
          />
        </div>
      )}
    </div>
  );
}

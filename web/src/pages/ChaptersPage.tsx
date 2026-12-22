import { useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useShallow } from "zustand/react/shallow";
import {
  CheckSquare,
  Clapperboard,
  Download,
  FileEdit,
  FolderArchive,
  Image as ImageIcon,
  ListChecks,
  Play,
  RefreshCw,
  RotateCcw,
  Save,
  Sparkles,
  Square,
  Subtitles,
  X,
} from "lucide-react";
import { UiSelect, UiSwitch } from "@/components/ui";
import { api, pickDirectory } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type {
  ChapterStatus,
  CharacterSheetMode,
  ShotGranularity,
  WorkflowMode,
} from "@/types/models";

const STATUS_META: Record<ChapterStatus, { label: string; tone: string }> = {
  raw: { label: "未处理", tone: "bg-slate-500/10 text-slate-500" },
  annotating: { label: "批注中", tone: "bg-blue-500/15 text-blue-500" },
  annotated: { label: "待审校", tone: "bg-amber-500/15 text-amber-600" },
  reviewed: { label: "已审校", tone: "bg-indigo-500/15 text-indigo-500" },
  queued: { label: "排队中", tone: "bg-purple-500/15 text-purple-500" },
  synthesizing: { label: "合成中", tone: "bg-cyan-500/15 text-cyan-600" },
  synthesized: { label: "待混音", tone: "bg-teal-500/15 text-teal-600" },
  paused: { label: "已暂停", tone: "bg-orange-500/15 text-orange-500" },
  exporting: { label: "母带导出", tone: "bg-violet-500/15 text-violet-500" },
  done: { label: "已完成", tone: "bg-emerald-500/15 text-emerald-600" },
  failed: { label: "失败", tone: "bg-red-500/15 text-red-500" },
};

export function ChaptersPage() {
  const {
    activeProject,
    bootstrap,
    searchQuery,
    refreshActiveProject,
    openReviewChapter,
    playPlaylist,
    setNav,
    upsertQueueSnapshot,
    setActiveQueueId,
    confirmAction,
    notify,
  } = useAppStore(
    useShallow((s) => ({
      activeProject: s.activeProject,
      bootstrap: s.bootstrap,
      searchQuery: s.searchQuery,
      refreshActiveProject: s.refreshActiveProject,
      openReviewChapter: s.openReviewChapter,
      playPlaylist: s.playPlaylist,
      setNav: s.setNav,
      upsertQueueSnapshot: s.upsertQueueSnapshot,
      setActiveQueueId: s.setActiveQueueId,
      confirmAction: s.confirmAction,
      notify: s.notify,
    }))
  );

  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [filterStatus, setFilterStatus] = useState<string>("all");
  const [rangeStart, setRangeStart] = useState<string>("");
  const [rangeEnd, setRangeEnd] = useState<string>("");
  const [busy, setBusy] = useState(false);
  const [showVisualBar, setShowVisualBar] = useState(false);
  const lastClickedIdxRef = useRef<number | null>(null);
  const listScrollRef = useRef<HTMLDivElement | null>(null);

  const activeBookId = activeProject?.book.id ?? null;
  useEffect(() => {
    setSelected(new Set());
    lastClickedIdxRef.current = null;
  }, [activeBookId]);

  const chapters = activeProject?.chapters ?? [];
  const filtered = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return chapters.filter((c) => {
      if (filterStatus !== "all" && c.status !== filterStatus) return false;
      if (!q) return true;
      return (
        c.title.toLowerCase().includes(q) || c.volume_name.toLowerCase().includes(q)
      );
    });
  }, [chapters, searchQuery, filterStatus]);

  const allFilteredSelected =
    filtered.length > 0 && filtered.every((c) => selected.has(c.id));

  const rowVirtualizer = useVirtualizer({
    count: filtered.length,
    getScrollElement: () => listScrollRef.current,
    estimateSize: () => 56,
    overscan: 12,
  });

  const minChapterIndex = filtered.length > 0 ? filtered[0].chapter_index : 1;
  const maxChapterIndex =
    filtered.length > 0 ? filtered[filtered.length - 1].chapter_index : 1;

  if (!activeProject) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
        请先在首页打开或新建一个小说项目。
      </div>
    );
  }

  const toggleOne = (id: string, rowIdx: number, shiftKey: boolean) => {
    setSelected((prev) => {
      const next = new Set(prev);
      const willSelect = !next.has(id);
      if (shiftKey && lastClickedIdxRef.current !== null) {
        const lo = Math.min(lastClickedIdxRef.current, rowIdx);
        const hi = Math.max(lastClickedIdxRef.current, rowIdx);
        for (let i = lo; i <= hi; i++) {
          const item = filtered[i];
          if (!item) continue;
          if (willSelect) next.add(item.id);
          else next.delete(item.id);
        }
      } else {
        if (willSelect) next.add(id);
        else next.delete(id);
      }
      return next;
    });
    lastClickedIdxRef.current = rowIdx;
  };

  const toggleAll = () => {
    if (allFilteredSelected) {
      setSelected((prev) => {
        const next = new Set(prev);
        for (const c of filtered) next.delete(c.id);
        return next;
      });
    } else {
      setSelected((prev) => {
        const next = new Set(prev);
        for (const c of filtered) next.add(c.id);
        return next;
      });
    }
  };

  const applyRangeSelection = (mode: "add" | "replace" | "remove") => {
    if (filtered.length === 0) {
      notify("warning", "当前列表没有可勾选的章节");
      return;
    }
    const startRaw = rangeStart.trim() === "" ? minChapterIndex : Number(rangeStart);
    const endRaw = rangeEnd.trim() === "" ? maxChapterIndex : Number(rangeEnd);
    if (!Number.isFinite(startRaw) || !Number.isFinite(endRaw)) {
      notify("warning", "请输入有效的起始和结束章节序号（例如 1 到 20）");
      return;
    }
    const lo = Math.min(Math.floor(startRaw), Math.floor(endRaw));
    const hi = Math.max(Math.floor(startRaw), Math.floor(endRaw));
    const matched = filtered.filter((c) => c.chapter_index >= lo && c.chapter_index <= hi);
    if (matched.length === 0) {
      notify("warning", `当前筛选条件下没有序号在 #${lo} ~ #${hi} 范围内的章节`);
      return;
    }
    setSelected((prev) => {
      const next = mode === "replace" ? new Set<string>() : new Set(prev);
      for (const ch of matched) {
        if (mode === "remove") next.delete(ch.id);
        else next.add(ch.id);
      }
      return next;
    });
    const verb = mode === "remove" ? "已取消勾选" : mode === "replace" ? "已仅勾选" : "已勾选";
    notify("success", `${verb}第 #${lo} ~ #${hi} 章（命中 ${matched.length} 章）`);
  };

  const selectPendingBatch = (limit: number) => {
    const pending = filtered.filter((c) => c.status !== "done").slice(0, limit);
    if (pending.length === 0) {
      notify("info", "当前列表中的章节已全部完成");
      return;
    }
    setSelected(new Set(pending.map((c) => c.id)));
    const first = pending[0].chapter_index;
    const last = pending[pending.length - 1].chapter_index;
    setRangeStart(String(first));
    setRangeEnd(String(last));
    notify("success", `已勾选未完成的 ${pending.length} 章（#${first} ~ #${last}）`);
  };

  const runSelected = async (mode: WorkflowMode, forceReannotate = false) => {
    const ids = Array.from(selected);
    if (ids.length === 0) {
      notify("warning", "请先勾选至少一个章节");
      return;
    }
    try {
      const snap = await api.startPipeline({
        book_id: activeProject.book.id,
        chapter_ids: ids,
        workflow_mode: mode,
        force_reannotate: forceReannotate,
        bypass_cache: forceReannotate,
      });
      upsertQueueSnapshot(snap);
      setActiveQueueId(snap.queue_id);
      setNav("queue");
      notify(
        "success",
        `已创建独立队列「${snap.label}」，可随时返回继续为本书或其他小说创建新队列`
      );
    } catch (err) {
      notify("error", `启动队列失败：${String(err)}`);
    }
  };

  const handleReset = async () => {
    const ids = Array.from(selected);
    if (ids.length === 0) return;
    const confirmed = await confirmAction({
      title: `重置所选 ${ids.length} 个章节？`,
      description: "将清空所选章节的剧本标注与语音片段缓存，以便重新从头标注与合成（不影响其他章节）。",
      confirmLabel: "确认重置",
      tone: "warning",
    });
    if (!confirmed) return;
    setBusy(true);
    try {
      await api.resetChaptersForReprocess(ids);
      await refreshActiveProject();
      notify("success", `已重置 ${ids.length} 个章节`);
    } catch (err) {
      notify("error", `重置失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleBatchExport = async () => {
    const dest = await pickDirectory();
    if (!dest) return;
    setBusy(true);
    try {
      const [dir, count] = await api.batchExportChapters({
        chapterIds: Array.from(selected),
        destinationRoot: dest,
        nestedChapterDirs: true,
        includeTextFile: false,
      });
      notify("success", `已结构化导出 ${count} 章成品音频（含同步字幕）至：${dir}`);
    } catch (err) {
      notify("error", `导出失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleExportBundle = async () => {
    const targetIds =
      selected.size > 0
        ? Array.from(selected)
        : chapters.filter((c) => c.status === "done").map((c) => c.id);
    if (targetIds.length === 0) {
      notify("warning", "请先勾选章节或先完成至少一章音频合成");
      return;
    }
    const dest = await pickDirectory();
    if (!dest) return;
    setBusy(true);
    try {
      const res = await api.exportChaptersBundle({
        chapterIds: targetIds,
        destinationRoot: dest,
        options: {
          include_srt: true,
          include_lrc: true,
          include_text_file: true,
          include_images: true,
          include_timeline_json: true,
        },
      });
      const totalImgs = res.reduce((acc, r) => acc + r.exported_images, 0);
      notify(
        "success",
        `已导出 ${res.length} 章图文素材包（含 timeline.json、字幕与 ${totalImgs} 张分镜图）`
      );
    } catch (err) {
      notify("error", `导出素材包失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleExportJianying = async () => {
    const targetIds =
      selected.size > 0
        ? Array.from(selected)
        : chapters.filter((c) => c.status === "done").map((c) => c.id);
    if (targetIds.length === 0) {
      notify("warning", "请先勾选章节或先完成至少一章音频合成");
      return;
    }
    const dest = await pickDirectory();
    if (!dest) return;
    setBusy(true);
    try {
      const res = await api.exportJianyingDrafts({
        chapterIds: targetIds,
        destinationRoot: dest,
      });
      const missingCount = res.reduce((acc, r) => acc + r.missing_shot_ids.length, 0);
      notify(
        "success",
        `已生成 ${res.length} 个剪映专业版草稿目录${missingCount > 0 ? `（${missingCount} 个缺失镜头已自动无缝延展防黑屏）` : ""}，直接复制到剪映 Drafts 目录即可打开`
      );
    } catch (err) {
      notify("error", `导出剪映草稿失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const updateBookVisual = async (patch: Partial<typeof activeProject.book>) => {
    if (!activeProject) return;
    try {
      await api.updateBook({ ...activeProject.book, ...patch });
      await refreshActiveProject();
    } catch (err) {
      notify("error", `保存项目视觉设定失败：${String(err)}`);
    }
  };

  const playDoneFrom = (chapterId: string) => {
    const doneList = chapters
      .filter((c) => c.status === "done" && c.export_path)
      .map((c) => ({
        id: c.id,
        title: `${String(c.chapter_index).padStart(3, "0")} ${c.title}`,
        subtitle: activeProject.book.title,
        path: c.export_path,
      }));
    const startIdx = doneList.findIndex((x) => x.id === chapterId);
    if (startIdx >= 0) {
      playPlaylist(doneList, startIdx);
    }
  };

  return (
    <div className="flex h-full flex-col">
      {/* 顶部工具栏 */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--nv-border)] px-6 py-4">
        <div className="flex flex-wrap items-center gap-3">
          <div>
            <h1 className="text-lg font-semibold">{activeProject.book.title}</h1>
            <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11px] text-[var(--nv-text-muted)] tabular-nums">
              <span>正文 {(activeProject.book_totals?.total_chars ?? 0).toLocaleString()} 字</span>
              <span>·</span>
              <span>
                本书累计 Token{" "}
                <strong className="font-semibold text-[var(--nv-text)]">
                  {(activeProject.book_totals?.llm_total_tokens ?? 0).toLocaleString()}
                </strong>
              </span>
              <span>·</span>
              <span>
                累计语音{" "}
                <strong className="font-semibold text-[var(--nv-text)]">
                  {(activeProject.book_totals?.fish_chars ?? 0).toLocaleString()}
                </strong>{" "}
                字符
              </span>
            </div>
          </div>
          <UiSelect
            value={filterStatus}
            onValueChange={setFilterStatus}
            size="sm"
            className="w-40"
            options={[
              { value: "all", label: `全部状态 (${chapters.length})` },
              { value: "raw", label: "未处理", dotColor: "#64748b" },
              { value: "annotated", label: "待审校", dotColor: "#f59e0b" },
              { value: "done", label: "已完成", dotColor: "#16a34a" },
              { value: "failed", label: "失败", dotColor: "#dc2626" },
            ]}
          />
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <button
            onClick={() => runSelected("auto", false)}
            disabled={selected.size === 0 || busy}
            className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-3.5 py-2 text-xs font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)] disabled:opacity-40"
          >
            <Sparkles className="h-3.5 w-3.5" />
            一键全自动 ({selected.size})
          </button>
          <button
            onClick={() => runSelected("review", false)}
            disabled={selected.size === 0 || busy}
            className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3 py-2 text-xs font-medium transition hover:border-[var(--nv-primary)] disabled:opacity-40"
          >
            仅标注待审校
          </button>
          <button
            onClick={handleReset}
            disabled={selected.size === 0 || busy}
            className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3 py-2 text-xs font-medium text-[var(--nv-text-muted)] transition hover:border-[var(--nv-warning)] hover:text-[var(--nv-warning)] disabled:opacity-40"
          >
            <RotateCcw className="h-3.5 w-3.5" />
            重置重跑
          </button>
          <button
            onClick={handleBatchExport}
            disabled={busy}
            className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3 py-2 text-xs font-medium transition hover:border-[var(--nv-primary)]"
          >
            <Download className="h-3.5 w-3.5" />
            导出音频+字幕
          </button>
          <button
            onClick={handleExportBundle}
            disabled={busy}
            title="导出音频 + .srt/.lrc + 分镜图片序列 + timeline.json"
            className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3 py-2 text-xs font-medium transition hover:border-[var(--nv-primary)]"
          >
            <FolderArchive className="h-3.5 w-3.5" />
            导出素材包
          </button>
          <button
            onClick={handleExportJianying}
            disabled={busy}
            title="生成可直接复制到剪映专业版 Drafts 目录的草稿（音轨 + 图片轨 + 字幕轨）"
            className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-primary)]/40 bg-[var(--nv-primary-soft)]/50 px-3 py-2 text-xs font-medium text-[var(--nv-primary)] transition hover:bg-[var(--nv-primary)] hover:text-white"
          >
            <Clapperboard className="h-3.5 w-3.5" />
            导出剪映草稿
          </button>
          <div
            className={`inline-flex items-center gap-2 rounded-xl border px-3 py-1.5 text-xs font-medium transition ${
              activeProject.book.enable_visual_pipeline
                ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                : "border-[var(--nv-border)] text-[var(--nv-text-muted)]"
            }`}
            title="开启后，一键全自动会在 LLM 处理文本时按需产出章节过程图与角色参考图"
          >
            <ImageIcon className="h-3.5 w-3.5" />
            <span>自动出图</span>
            <UiSwitch
              checked={Boolean(activeProject.book.enable_visual_pipeline)}
              onCheckedChange={(checked) =>
                void updateBookVisual({ enable_visual_pipeline: checked })
              }
            />
          </div>
          <button
            onClick={() => setShowVisualBar((v) => !v)}
            className={`inline-flex items-center gap-1.5 rounded-xl border px-3 py-2 text-xs font-medium transition ${
              showVisualBar
                ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                : "border-[var(--nv-border)] text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)]"
            }`}
          >
            画风/分镜设置
          </button>
          <button
            onClick={() => refreshActiveProject()}
            className="rounded-xl border border-[var(--nv-border)] p-2 text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
            title="刷新列表"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>

      {/* 项目级视觉画风与分镜配置折叠条 */}
      {showVisualBar && (
        <div className="border-b border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-6 py-3.5 space-y-3 text-xs">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-3">
              <span className="font-semibold text-sm">全书视觉画风与分镜设置</span>
              <div className="flex items-center gap-2 rounded-full border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-1">
                <span className="text-[11px] text-[var(--nv-text-muted)]">
                  自动流水线启用分镜出图
                </span>
                <UiSwitch
                  checked={Boolean(activeProject.book.enable_visual_pipeline)}
                  onCheckedChange={(checked) =>
                    void updateBookVisual({ enable_visual_pipeline: checked })
                  }
                />
              </div>
            </div>
            <span className="text-[11px] text-[var(--nv-text-muted)]">
              推荐「全文按需分镜」：通读全章后统筹规划 3~10 个高细节核心镜头（每章至少 1 镜，全面覆盖全章内容）
            </span>
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
            <div className="min-w-0 space-y-1">
              <span className="block font-medium text-[var(--nv-text-muted)]">全局画风预设</span>
              <UiSelect
                size="sm"
                className="w-full"
                value={activeProject.book.visual_style_preset || "chinese_anime"}
                onValueChange={(presetId) => {
                  const styleObj = bootstrap?.visual_styles?.find((s) => s.id === presetId);
                  void updateBookVisual({
                    visual_style_preset: presetId,
                    visual_style_prompt: styleObj?.prompt ?? activeProject.book.visual_style_prompt,
                    visual_negative_prompt:
                      styleObj?.negative_prompt ?? activeProject.book.visual_negative_prompt,
                  });
                }}
                options={(
                  bootstrap?.visual_styles ?? [
                    { id: "chinese_anime", name: "国风仙侠厚涂", prompt: "", negative_prompt: "" },
                  ]
                ).map((s) => ({ value: s.id, label: s.name }))}
              />
            </div>

            <div className="min-w-0 space-y-1">
              <span className="block font-medium text-[var(--nv-text-muted)]">画面比例</span>
              <UiSelect
                size="sm"
                className="w-full"
                value={activeProject.book.aspect_ratio || "16:9"}
                onValueChange={(v) => void updateBookVisual({ aspect_ratio: v })}
                options={[
                  { value: "16:9", label: "16:9 横屏", description: "1920×1080 标准横屏视频" },
                  { value: "9:16", label: "9:16 竖屏", description: "1080×1920 抖音/短视频竖屏" },
                  { value: "4:3", label: "4:3 复古", description: "1440×1080 经典比例" },
                  { value: "1:1", label: "1:1 方图", description: "1080×1080 方形画面" },
                ]}
              />
            </div>

            <div className="min-w-0 space-y-1">
              <span className="block font-medium text-[var(--nv-text-muted)]">过程图触发策略</span>
              <UiSelect
                size="sm"
                className="w-full"
                value={activeProject.book.shot_granularity || "on_demand"}
                onValueChange={(v) =>
                  void updateBookVisual({ shot_granularity: v as ShotGranularity })
                }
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
            </div>

            <div className="min-w-0 space-y-1">
              <span className="block font-medium text-[var(--nv-text-muted)]">角色参考图模式</span>
              <UiSelect
                size="sm"
                className="w-full"
                value={activeProject.book.character_sheet_mode || "body_base"}
                onValueChange={(v) =>
                  void updateBookVisual({ character_sheet_mode: v as CharacterSheetMode })
                }
                options={[
                  {
                    value: "body_base",
                    label: "全身素体体态参考（推荐）",
                    description: "极简纯色打底，锁定身材相貌，分镜按剧情换装",
                  },
                  {
                    value: "costumed",
                    label: "标准着装定妆照",
                    description: "固定常服立绘",
                  },
                ]}
              />
            </div>

            <div className="min-w-0 space-y-1 sm:col-span-2 lg:col-span-4">
              <span className="block font-medium text-[var(--nv-text-muted)]">自定义画风提示词</span>
              <div className="flex gap-1.5">
                <input
                  key={`${activeProject.book.id}:${activeProject.book.visual_style_preset}:${activeProject.book.visual_style_prompt}`}
                  defaultValue={activeProject.book.visual_style_prompt}
                  onBlur={(e) => {
                    if (e.target.value !== activeProject.book.visual_style_prompt) {
                      void updateBookVisual({ visual_style_prompt: e.target.value });
                    }
                  }}
                  placeholder="留空自动使用预设画风（修改后失焦自动保存）"
                  className="w-full rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1.5 text-xs outline-none focus:border-[var(--nv-primary)]"
                />
                <span className="inline-flex items-center px-1 text-[var(--nv-text-muted)]" title="失焦自动保存">
                  <Save className="h-3.5 w-3.5" />
                </span>
              </div>
            </div>
          </div>
        </div>
      )}

      {/* 章节范围快速勾选条 */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-[var(--nv-border)] bg-[var(--nv-canvas)]/60 px-6 py-2.5 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1 font-medium text-[var(--nv-text-muted)]">
            <ListChecks className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
            范围勾选：
          </span>
          <input
            type="number"
            min={minChapterIndex}
            max={maxChapterIndex}
            value={rangeStart}
            onChange={(e) => setRangeStart(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && applyRangeSelection("replace")}
            placeholder={`起始 #${minChapterIndex}`}
            className="w-24 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1 text-xs tabular-nums outline-none focus:border-[var(--nv-primary)]"
          />
          <span className="text-[var(--nv-text-muted)]">至</span>
          <input
            type="number"
            min={minChapterIndex}
            max={maxChapterIndex}
            value={rangeEnd}
            onChange={(e) => setRangeEnd(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && applyRangeSelection("replace")}
            placeholder={`结束 #${maxChapterIndex}`}
            className="w-24 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1 text-xs tabular-nums outline-none focus:border-[var(--nv-primary)]"
          />
          <button
            onClick={() => applyRangeSelection("replace")}
            className="rounded-lg bg-[var(--nv-primary-soft)] px-2.5 py-1 font-medium text-[var(--nv-primary)] transition hover:bg-[var(--nv-primary)] hover:text-white"
            title="清空原选区并勾选该范围章节"
          >
            勾选范围
          </button>
          <button
            onClick={() => applyRangeSelection("add")}
            className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1 font-medium text-[var(--nv-text)] transition hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)]"
            title="保留已选章节并追加该范围"
          >
            +追加范围
          </button>
          <button
            onClick={() => applyRangeSelection("remove")}
            className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1 text-[var(--nv-text-muted)] transition hover:border-[var(--nv-warning)] hover:text-[var(--nv-warning)]"
            title="从已选中移除该范围"
          >
            取消范围
          </button>

          <span className="mx-1 h-3.5 w-px bg-[var(--nv-border)]" />

          <button
            onClick={() => selectPendingBatch(10)}
            className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2 py-1 text-[11px] text-[var(--nv-text-muted)] transition hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)]"
          >
            未完成前 10 章
          </button>
          <button
            onClick={() => selectPendingBatch(50)}
            className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2 py-1 text-[11px] text-[var(--nv-text-muted)] transition hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)]"
          >
            未完成前 50 章
          </button>
        </div>

        <div className="flex items-center gap-2 text-[11px] text-[var(--nv-text-muted)]">
          <span>
            已选 <strong className="text-[var(--nv-primary)]">{selected.size}</strong> /{" "}
            {filtered.length} 章 · 支持 Shift+点击连选
          </span>
          {selected.size > 0 && (
            <button
              onClick={() => setSelected(new Set())}
              className="inline-flex items-center gap-0.5 rounded-md border border-[var(--nv-border)] px-1.5 py-0.5 text-[11px] hover:text-[var(--nv-text)]"
            >
              <X className="h-3 w-3" />
              清空
            </button>
          )}
        </div>
      </div>

      {/* 表头 */}
      <div className="grid grid-cols-[44px_76px_1fr_92px_100px_148px] items-center border-b border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-6 py-2.5 text-xs font-medium text-[var(--nv-text-muted)]">
        <button
          onClick={toggleAll}
          aria-label={allFilteredSelected ? "取消全选当前列表" : "全选当前列表"}
          title={allFilteredSelected ? "取消全选当前列表" : "全选当前列表"}
          className="flex items-center justify-center"
        >
          {allFilteredSelected ? (
            <CheckSquare className="h-4 w-4 text-[var(--nv-primary)]" />
          ) : (
            <Square className="h-4 w-4" />
          )}
        </button>
        <span>序号</span>
        <span>章节标题</span>
        <span className="text-right pr-4">字数</span>
        <span>状态</span>
        <span className="text-right">操作</span>
      </div>

      {/* 虚拟滚动列表体（支持数千章流畅滚动） */}
      <div ref={listScrollRef} className="flex-1 overflow-y-auto">
        <div
          className="relative w-full"
          style={{ height: `${rowVirtualizer.getTotalSize()}px` }}
        >
          {rowVirtualizer.getVirtualItems().map((vRow) => {
            const rowIdx = vRow.index;
            const ch = filtered[rowIdx];
            if (!ch) return null;
            const isSel = selected.has(ch.id);
            const meta = STATUS_META[ch.status] ?? STATUS_META.raw;
            return (
              <div
                key={ch.id}
                data-index={rowIdx}
                ref={rowVirtualizer.measureElement}
                style={{ transform: `translateY(${vRow.start}px)` }}
                className={`absolute left-0 top-0 grid w-full grid-cols-[44px_76px_1fr_92px_100px_148px] items-center border-b border-[var(--nv-border)] px-6 py-3 text-sm transition hover:bg-[var(--nv-canvas)]/70 ${
                  isSel ? "bg-[var(--nv-primary-soft)]/35" : ""
                }`}
              >
                <button
                  onClick={(e) => toggleOne(ch.id, rowIdx, e.shiftKey)}
                  title="点击勾选，按住 Shift 点击可连续范围勾选"
                  className="flex items-center justify-center"
                >
                  {isSel ? (
                    <CheckSquare className="h-4 w-4 text-[var(--nv-primary)]" />
                  ) : (
                    <Square className="h-4 w-4 text-[var(--nv-text-muted)]" />
                  )}
                </button>
                <span className="font-mono text-xs text-[var(--nv-text-muted)]">
                  #{String(ch.chapter_index).padStart(3, "0")}
                </span>
                <div className="min-w-0 pr-4">
                  <div className="truncate font-medium">
                    {ch.volume_name && (
                      <span className="mr-1.5 text-xs text-[var(--nv-text-muted)]">
                        [{ch.volume_name}]
                      </span>
                    )}
                    {ch.title}
                  </div>
                  {ch.error_message && (
                    <div className="truncate text-xs text-[var(--nv-danger)]">
                      {ch.error_message}
                    </div>
                  )}
                </div>
                <span className="pr-4 text-right text-xs tabular-nums text-[var(--nv-text-muted)]">
                  {ch.char_count.toLocaleString()}
                </span>
                <div className="flex flex-wrap items-center gap-1">
                  <span className={`inline-block rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${meta.tone}`}>
                    {meta.label}
                  </span>
                  {ch.subtitle_srt_path && (
                    <span
                      title="已生成精准字幕"
                      className="inline-flex items-center rounded-full bg-sky-500/10 px-1.5 py-0.5 text-[10px] font-medium text-sky-600"
                    >
                      <Subtitles className="h-2.5 w-2.5 mr-0.5" />
                      SRT
                    </span>
                  )}
                  {ch.visual_status && ch.visual_status !== "none" && (
                    <span
                      title={`分镜状态：${ch.visual_status}`}
                      className={`inline-flex items-center rounded-full px-1.5 py-0.5 text-[10px] font-medium ${
                        ch.visual_status === "done"
                          ? "bg-emerald-500/12 text-emerald-600"
                          : ch.visual_status === "partial"
                            ? "bg-amber-500/15 text-amber-600"
                            : "bg-indigo-500/12 text-indigo-500"
                      }`}
                    >
                      <ImageIcon className="h-2.5 w-2.5 mr-0.5" />
                      {ch.visual_status === "done"
                        ? "配图完成"
                        : ch.visual_status === "partial"
                          ? "部分缺图"
                          : ch.visual_status === "planned"
                            ? "已分镜"
                            : "出图中"}
                    </span>
                  )}
                </div>
                <div className="flex items-center justify-end gap-1.5">
                  {ch.status === "done" && ch.export_path && (
                    <button
                      onClick={() => playDoneFrom(ch.id)}
                      title="加入底部循环播放器试听"
                      className="inline-flex items-center gap-1 rounded-lg bg-[var(--nv-primary-soft)] px-2.5 py-1 text-xs font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white"
                    >
                      <Play className="h-3 w-3" />
                      播放
                    </button>
                  )}
                  <button
                    onClick={() => openReviewChapter(ch.id)}
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--nv-border)] px-2.5 py-1 text-xs font-medium hover:border-[var(--nv-primary)]"
                  >
                    <FileEdit className="h-3 w-3" />
                    审校
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

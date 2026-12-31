import { useMemo, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import {
  Activity,
  AudioLines,
  BookOpen,
  Cpu,
  Image as ImageIcon,
  Layers,
  Pause,
  Play,
  Radio,
  RotateCw,
  Square,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { api } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { PipelineProgressSnapshot, WorkflowMode } from "@/types/models";

const QUEUE_STATE_META: Record<string, { label: string; tone: string; pulse?: boolean }> = {
  idle: { label: "空闲", tone: "bg-slate-500/10 text-slate-500" },
  running: { label: "运行中", tone: "bg-blue-500/15 text-blue-500", pulse: true },
  pausing: { label: "等待暂停", tone: "bg-amber-500/15 text-amber-500", pulse: true },
  paused: { label: "已暂停", tone: "bg-amber-500/20 text-amber-600" },
  cancelling: { label: "等待中止", tone: "bg-orange-500/15 text-orange-500", pulse: true },
  cancelled: { label: "已中止", tone: "bg-slate-500/15 text-slate-500" },
  done: { label: "已完成", tone: "bg-emerald-500/15 text-emerald-600" },
};

const SUB_STAGE_BADGE: Record<string, { label: string; cls: string }> = {
  pending: { label: "待执行", cls: "bg-slate-500/10 text-slate-500" },
  running: { label: "进行中", cls: "bg-blue-500/15 text-blue-500" },
  paused: { label: "已暂停", cls: "bg-amber-500/15 text-amber-600" },
  done: { label: "已完成", cls: "bg-emerald-500/15 text-emerald-600" },
  skipped: { label: "已跳过/复用", cls: "bg-slate-500/10 text-slate-500" },
  cancelled: { label: "已中止", cls: "bg-slate-500/15 text-slate-500" },
  failed: { label: "失败", cls: "bg-red-500/15 text-red-500" },
};

const TRACE_STATUS_BADGE: Record<string, { label: string; cls: string }> = {
  sending: { label: "请求中", cls: "bg-blue-500/15 text-blue-500" },
  retrying: { label: "重试中", cls: "bg-amber-500/15 text-amber-500" },
  done: { label: "成功", cls: "bg-emerald-500/15 text-emerald-600" },
  failed: { label: "失败", cls: "bg-red-500/15 text-red-500" },
};

function formatCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 10_000) return `${(n / 1_000).toFixed(1)}k`;
  return n.toLocaleString();
}

export function QueuePage() {
  const {
    projects,
    activeProject,
    queues,
    activeQueueId,
    setActiveQueueId,
    upsertQueueSnapshot,
    removeQueue,
    llmTraces,
    fishTraces,
    imageTraces,
    refreshProxyRoutes,
    clearTraces,
    notify,
  } = useAppStore(
    useShallow((s) => ({
      projects: s.projects,
      activeProject: s.activeProject,
      queues: s.queues,
      activeQueueId: s.activeQueueId,
      setActiveQueueId: s.setActiveQueueId,
      upsertQueueSnapshot: s.upsertQueueSnapshot,
      removeQueue: s.removeQueue,
      llmTraces: s.llmTraces,
      fishTraces: s.fishTraces,
      imageTraces: s.imageTraces,
      refreshProxyRoutes: s.refreshProxyRoutes,
      clearTraces: s.clearTraces,
      notify: s.notify,
    }))
  );

  const [traceTab, setTraceTab] = useState<"llm" | "fish" | "image">("llm");
  const [traceScope, setTraceScope] = useState<"queue" | "all">("queue");

  const snap: PipelineProgressSnapshot | null = useMemo(() => {
    if (queues.length === 0) return null;
    return queues.find((q) => q.queue_id === activeQueueId) ?? queues[0];
  }, [queues, activeQueueId]);

  const selectedBookSummary = useMemo(() => {
    if (!snap) return null;
    if (activeProject?.book.id === snap.book_id) {
      return activeProject.book_totals;
    }
    const p = projects.find((x) => x.id === snap.book_id);
    if (!p) return null;
    return {
      total_chars: p.total_chars,
      llm_prompt_tokens: p.llm_prompt_tokens,
      llm_cached_tokens: p.llm_cached_tokens,
      llm_completion_tokens: p.llm_completion_tokens,
      llm_total_tokens: p.llm_total_tokens,
      fish_chars: p.fish_chars,
      fish_utf8_bytes: p.fish_utf8_bytes,
    };
  }, [snap, activeProject, projects]);

  const scopedLlmTraces = useMemo(() => {
    if (traceScope === "all" || !snap) return llmTraces;
    return llmTraces.filter((ev) => ev.queue_id === snap.queue_id);
  }, [llmTraces, traceScope, snap]);

  const scopedFishTraces = useMemo(() => {
    if (traceScope === "all" || !snap) return fishTraces;
    return fishTraces.filter((ev) => ev.queue_id === snap.queue_id);
  }, [fishTraces, traceScope, snap]);

  const scopedImageTraces = useMemo(() => {
    if (traceScope === "all" || !snap) return imageTraces;
    return imageTraces.filter((ev) => ev.queue_id === snap.queue_id || ev.queue_id === "");
  }, [imageTraces, traceScope, snap]);

  const isRunning = Boolean(snap?.is_running);
  const effectiveState = snap ? snap.queue_state || (isRunning ? "running" : "done") : "idle";
  const stateMeta = QUEUE_STATE_META[effectiveState] ?? QUEUE_STATE_META.idle;
  const inflight = snap?.inflight_requests ?? 0;

  const resumableChapterIds = (snap?.chapters ?? [])
    .filter((c) => ["failed", "paused", "cancelled"].includes(c.stage))
    .map((c) => c.chapter_id);

  const sendControl = async (
    queueId: string,
    action: "pause" | "resume" | "cancel",
    chapterId?: string
  ) => {
    try {
      if (action === "resume") {
        await refreshProxyRoutes();
      }
      await api.controlPipeline(action, queueId, chapterId ?? null);
      notify(
        "info",
        action === "pause"
          ? "已发送暂停指令：在途请求完成后立即挂起，不再发起新请求"
          : action === "resume"
            ? "已刷新代理并恢复该队列执行"
            : "已发送中止指令：立即中断在途请求并保留已缓存进度"
      );
    } catch (err) {
      notify("error", `控制指令失败：${String(err)}`);
    }
  };

  const retryChapters = async (targetSnap: PipelineProgressSnapshot, chapterIds: string[]) => {
    if (chapterIds.length === 0) return;
    await refreshProxyRoutes();
    try {
      const mode: WorkflowMode = (targetSnap.workflow_mode as WorkflowMode) || "auto";
      const nextSnap = await api.startPipeline({
        book_id: targetSnap.book_id,
        label: `续传 · ${targetSnap.label}`,
        chapter_ids: chapterIds,
        workflow_mode: mode,
        force_reannotate: false,
        bypass_cache: false,
      });
      upsertQueueSnapshot(nextSnap);
      setActiveQueueId(nextSnap.queue_id);
      notify("success", `已为《${targetSnap.book_title}》创建断点续传队列（${chapterIds.length} 章）`);
    } catch (err) {
      notify("error", `续传启动失败：${String(err)}`);
    }
  };

  const handleRemoveQueue = async (queueId: string) => {
    try {
      await removeQueue(queueId);
    } catch (err) {
      notify("warning", String(err));
    }
  };

  const fishInflightCount = scopedFishTraces.filter(
    (e) => e.status === "sending" || e.status === "retrying"
  ).length;
  const llmInflightCount = scopedLlmTraces.filter(
    (e) => e.status === "sending" || e.status === "retrying"
  ).length;
  const imageInflightCount = scopedImageTraces.filter(
    (e) => e.status === "sending" || e.status === "retrying"
  ).length;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* 多队列切换条（支持不同小说与同一小说的多个并发队列分别监控与控制） */}
      {queues.length > 0 && (
        <div className="flex items-center gap-2 overflow-x-auto border-b border-[var(--nv-border)] bg-[var(--nv-canvas)]/70 px-5 py-2.5">
          <div className="flex shrink-0 items-center gap-1.5 pr-1 text-xs font-semibold text-[var(--nv-text-muted)]">
            <Layers className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
            <span>队列 ({queues.length})</span>
          </div>
          {queues.map((q) => {
            const active = snap?.queue_id === q.queue_id;
            const qMeta = QUEUE_STATE_META[q.queue_state] ?? QUEUE_STATE_META.idle;
            return (
              <div
                key={q.queue_id}
                onClick={() => setActiveQueueId(q.queue_id)}
                role="button"
                tabIndex={0}
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === " ") setActiveQueueId(q.queue_id);
                }}
                className={`group flex shrink-0 cursor-pointer items-center gap-2.5 rounded-xl border px-3 py-1.5 text-xs transition ${
                  active
                    ? "border-[var(--nv-primary)] bg-[var(--nv-surface)] shadow-xs"
                    : "border-[var(--nv-border)] bg-[var(--nv-surface)]/65 hover:border-[var(--nv-primary)]/50 hover:bg-[var(--nv-surface)]"
                }`}
              >
                <span
                  className={`h-2 w-2 shrink-0 rounded-full ${
                    q.queue_state === "running"
                      ? "bg-blue-500 animate-pulse"
                      : q.queue_state === "paused" || q.queue_state === "pausing"
                        ? "bg-amber-500"
                        : q.queue_state === "done"
                          ? "bg-emerald-500"
                          : "bg-slate-400"
                  }`}
                />
                <div className="min-w-0 max-w-[200px]">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate font-semibold text-[var(--nv-text)]">
                      《{q.book_title}》
                    </span>
                    <span className="shrink-0 tabular-nums text-[10px] font-semibold text-[var(--nv-primary)]">
                      {q.overall_percent}%
                    </span>
                  </div>
                  <div className="flex items-center gap-1.5 truncate text-[10px] text-[var(--nv-text-muted)]">
                    <span className="truncate">{q.label}</span>
                    <span>·</span>
                    <span className={`rounded px-1 ${qMeta.tone}`}>{qMeta.label}</span>
                  </div>
                </div>

                {/* 快捷队列级控制按钮 */}
                <div
                  className="flex shrink-0 items-center gap-0.5 pl-1"
                  onClick={(e) => e.stopPropagation()}
                >
                  {q.is_running && q.queue_state === "running" && (
                    <button
                      onClick={() => sendControl(q.queue_id, "pause")}
                      title="暂停该队列"
                      className="rounded-md p-1 text-[var(--nv-text-muted)] hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-warning)]"
                    >
                      <Pause className="h-3 w-3" />
                    </button>
                  )}
                  {q.is_running && q.queue_state === "paused" && (
                    <button
                      onClick={() => sendControl(q.queue_id, "resume")}
                      title="继续该队列"
                      className="rounded-md p-1 text-[var(--nv-primary)] hover:bg-[var(--nv-primary-soft)]"
                    >
                      <Play className="h-3 w-3" />
                    </button>
                  )}
                  {q.is_running && (
                    <button
                      onClick={() => sendControl(q.queue_id, "cancel")}
                      title="中止该队列"
                      className="rounded-md p-1 text-[var(--nv-text-muted)] hover:bg-red-500/10 hover:text-[var(--nv-danger)]"
                    >
                      <Square className="h-3 w-3" />
                    </button>
                  )}
                  {!q.is_running && (
                    <button
                      onClick={() => void handleRemoveQueue(q.queue_id)}
                      title="移除该队列记录"
                      className="rounded-md p-1 text-[var(--nv-text-muted)] opacity-60 hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)] hover:opacity-100"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {/* 顶部选中队列控制栏 + 四维监控与用量 KPI */}
      <div className="border-b border-[var(--nv-border)] px-6 py-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2.5">
              <h1 className="text-lg font-semibold">
                {snap ? `《${snap.book_title}》· ${snap.label}` : "多队列流式并发监控中心"}
              </h1>
              <span
                className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-semibold ${stateMeta.tone}`}
              >
                {stateMeta.pulse && (
                  <span className="h-1.5 w-1.5 animate-ping rounded-full bg-current" />
                )}
                {stateMeta.label}
                {inflight > 0 && (effectiveState === "pausing" || effectiveState === "cancelling")
                  ? ` (${inflight})`
                  : ""}
              </span>
              {snap && (
                <span className="rounded-md bg-[var(--nv-canvas)] px-2 py-0.5 font-mono text-[10px] text-[var(--nv-text-muted)]">
                  ID: {snap.queue_id}
                </span>
              )}
            </div>
            <p className="mt-1 truncate text-xs text-[var(--nv-text-muted)]">
              {snap
                ? snap.summary_text
                : "当前无任务队列；可在「章节管理」勾选章节启动多个独立队列（支持同书分批或多书并行）。"}
            </p>
          </div>

          {/* 选中队列单一状态机控制按钮 */}
          {snap && (
            <div className="flex shrink-0 items-center gap-2">
              {isRunning ? (
                <>
                  {effectiveState === "running" && (
                    <button
                      onClick={() => sendControl(snap.queue_id, "pause")}
                      title="等待当前在途请求完成后立刻暂停，不再发起新请求"
                      className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3.5 py-1.5 text-xs font-medium transition hover:border-[var(--nv-warning)] hover:text-[var(--nv-warning)]"
                    >
                      <Pause className="h-3.5 w-3.5" />
                      暂停队列
                    </button>
                  )}

                  {effectiveState === "pausing" && (
                    <button
                      disabled
                      className="inline-flex items-center gap-1.5 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3.5 py-1.5 text-xs font-medium text-amber-600 opacity-85"
                    >
                      <Pause className="h-3.5 w-3.5" />
                      {inflight > 0 ? `等待暂停 (${inflight})...` : "正在暂停..."}
                    </button>
                  )}

                  {effectiveState === "paused" && (
                    <button
                      onClick={() => sendControl(snap.queue_id, "resume")}
                      title="刷新最新代理并继续执行该队列剩余任务"
                      className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-1.5 text-xs font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)]"
                    >
                      <Play className="h-3.5 w-3.5" />
                      继续队列
                    </button>
                  )}

                  {effectiveState === "cancelling" && (
                    <button
                      disabled
                      className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3.5 py-1.5 text-xs font-medium text-[var(--nv-text-muted)] opacity-60"
                    >
                      正在中止...
                    </button>
                  )}

                  <button
                    onClick={() => sendControl(snap.queue_id, "cancel")}
                    title="立即中断该队列在途请求并保留已缓存进度"
                    className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-danger)]/40 px-3.5 py-1.5 text-xs font-medium text-[var(--nv-danger)] transition hover:bg-[var(--nv-danger)] hover:text-white"
                  >
                    <Square className="h-3.5 w-3.5" />
                    中止队列
                  </button>
                </>
              ) : (
                resumableChapterIds.length > 0 && (
                  <button
                    onClick={() => retryChapters(snap, resumableChapterIds)}
                    title="已合成片段 100% 命中缓存跳过，仅继续未完成章节"
                    className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-1.5 text-xs font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)]"
                  >
                    <RotateCw className="h-3.5 w-3.5" />
                    恢复 / 重试未完成 ({resumableChapterIds.length})
                  </button>
                )
              )}
            </div>
          )}
        </div>

        {/* 四张监控 + 用量统计卡片 */}
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2 xl:grid-cols-4">
          <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
            <div className="flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
              <span className="inline-flex items-center gap-1.5 font-medium">
                <Activity className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
                ① LLM 批注池
              </span>
              <span className="font-semibold tabular-nums text-[var(--nv-text)]">
                {snap?.llm_chunks_done ?? 0} / {snap?.llm_chunks_total ?? 0} 块
              </span>
            </div>
            <div className="mt-1.5 flex items-center justify-between text-[11px] tabular-nums">
              <span className="text-[var(--nv-text-muted)]">
                在途：{snap?.llm_inflight ?? 0}
                {(snap?.llm_concurrency ?? 0) > 0 ? ` / ${snap?.llm_concurrency}` : ""} · 章节{" "}
                {snap?.annotate_done_chapters ?? 0}/{snap?.annotate_total_chapters ?? 0}
              </span>
              <span className="font-semibold text-[var(--nv-primary)]">
                {formatCompact(snap?.llm_total_tokens ?? 0)} tok
              </span>
            </div>
            <div className="mt-1 truncate text-[10px] tabular-nums text-[var(--nv-text-muted)]">
              输入 {formatCompact(snap?.llm_prompt_tokens ?? 0)}（缓存{" "}
              {formatCompact(snap?.llm_cached_tokens ?? 0)}）· 输出{" "}
              {formatCompact(snap?.llm_completion_tokens ?? 0)}
            </div>
          </div>

          <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
            <div className="flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
              <span className="inline-flex items-center gap-1.5 font-medium">
                <Radio className="h-3.5 w-3.5 text-cyan-500" />
                ② Fish 语音合成池
              </span>
              <span className="font-semibold tabular-nums text-[var(--nv-text)]">
                {snap?.synth_clips_done ?? 0} / {snap?.synth_clips_total ?? 0} 句
              </span>
            </div>
            <div className="mt-1.5 flex items-center justify-between text-[11px] tabular-nums">
              <span className="text-[var(--nv-text-muted)]">
                在途：{snap?.fish_inflight ?? 0} · 章节 {snap?.synth_done_chapters ?? 0}/
                {snap?.synth_total_chapters ?? 0}
              </span>
              <span className="font-semibold text-cyan-600 dark:text-cyan-400">
                {(snap?.fish_chars ?? 0).toLocaleString()} 字
              </span>
            </div>
            <div className="mt-1 truncate text-[10px] tabular-nums text-[var(--nv-text-muted)]">
              本队列语音字符数 · {((snap?.fish_utf8_bytes ?? 0) / 1024).toFixed(1)} KB UTF-8
            </div>
          </div>

          {(() => {
            const activeExports = (snap?.chapters ?? []).filter(
              (c) => c.export_status === "running"
            );
            const inflightExp = snap?.export_inflight ?? activeExports.length;
            const concExp = snap?.export_concurrency ?? 0;
            const liveExportText = activeExports
              .map(
                (c) =>
                  `#${String(c.chapter_index).padStart(3, "0")} ${c.export_stage_label || "导出中"} ${c.export_percent ?? 0}%`
              )
              .join(" · ");
            return (
              <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
                <div className="flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
                  <span className="inline-flex items-center gap-1.5 font-medium">
                    <Cpu className="h-3.5 w-3.5 text-emerald-500" />
                    ③ 广播级母带导出
                  </span>
                  <span className="font-semibold tabular-nums text-[var(--nv-text)]">
                    {snap?.export_done_chapters ?? 0} / {snap?.export_total_chapters ?? 0} 章
                  </span>
                </div>
                <div className="mt-1.5 flex items-center justify-between text-[11px] tabular-nums">
                  <span className="text-[var(--nv-text-muted)]">
                    并行：{inflightExp}
                    {concExp > 0 ? ` / ${concExp}` : ""} 章
                  </span>
                  <span className="text-[var(--nv-text-muted)]">
                    完成 {snap?.done_chapters ?? 0} · 失败 {snap?.failed_chapters ?? 0}
                    {(snap?.cancelled_chapters ?? 0) > 0
                      ? ` · 中止 ${snap?.cancelled_chapters}`
                      : ""}
                  </span>
                </div>
                <div
                  className="mt-1 truncate text-[10px] tabular-nums text-[var(--nv-text-muted)]"
                  title={liveExportText || "双遍 EBU R128 (-16 LUFS) + -1.5 dBTP + BGM 闪避"}
                >
                  {liveExportText || "双遍 EBU R128 (-16 LUFS) + -1.5 dBTP + BGM 闪避"}
                </div>
              </div>
            );
          })()}

          <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
            <div className="flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
              <span className="inline-flex items-center gap-1.5 font-medium">
                <BookOpen className="h-3.5 w-3.5 text-violet-500" />
                ④ 本书累计总消耗
              </span>
              <span className="font-semibold tabular-nums text-[var(--nv-text)]">
                {selectedBookSummary
                  ? `${formatCompact(selectedBookSummary.total_chars)} 字`
                  : "—"}
              </span>
            </div>
            <div className="mt-1.5 flex items-center justify-between text-[11px] tabular-nums">
              <span className="text-[var(--nv-text-muted)]">总 LLM Token</span>
              <span className="font-semibold text-violet-600 dark:text-violet-400">
                {(selectedBookSummary?.llm_total_tokens ?? 0).toLocaleString()}
              </span>
            </div>
            <div className="mt-1 flex items-center justify-between text-[10px] tabular-nums text-[var(--nv-text-muted)]">
              <span>累计语音字符</span>
              <span className="font-medium text-[var(--nv-text)]">
                {(selectedBookSummary?.fish_chars ?? 0).toLocaleString()} 字符
              </span>
            </div>
          </div>
        </div>
      </div>

      {/* 下半部：左侧双轨（LLM + Fish + 母带）章节进度矩阵 + 右侧 LLM / Fish 实时请求追踪 */}
      <div className="grid min-h-0 flex-1 grid-cols-1 divide-y divide-[var(--nv-border)] lg:grid-cols-[1fr_440px] lg:divide-x lg:divide-y-0">
        <div className="overflow-y-auto p-5 space-y-3">
          {!snap || snap.chapters.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center gap-1.5 text-sm text-[var(--nv-text-muted)]">
              <Layers className="h-6 w-6 opacity-40" />
              <span>队列空闲，请在「章节管理」勾选章节启动新队列</span>
            </div>
          ) : (
            snap.chapters.map((ch) => {
              const llmPct =
                ch.llm_status === "done" || ch.llm_status === "skipped"
                  ? 100
                  : ch.llm_total > 0
                    ? Math.round((ch.llm_done / ch.llm_total) * 100)
                    : 0;
              const synthPct =
                ch.synth_status === "done" || ch.synth_status === "skipped"
                  ? 100
                  : ch.synth_total > 0
                    ? Math.round((ch.synth_done / ch.synth_total) * 100)
                    : 0;
              const exportPct =
                ch.export_status === "done" || ch.export_status === "skipped"
                  ? 100
                  : Math.max(0, Math.min(100, ch.export_percent ?? 0));
              const llmBadge = SUB_STAGE_BADGE[ch.llm_status] ?? SUB_STAGE_BADGE.pending;
              const synthBadge = SUB_STAGE_BADGE[ch.synth_status] ?? SUB_STAGE_BADGE.pending;
              const exportBadge = SUB_STAGE_BADGE[ch.export_status] ?? SUB_STAGE_BADGE.pending;

              const isResumable =
                !isRunning && ["failed", "paused", "cancelled"].includes(ch.stage);
              const isActive =
                isRunning && !["done", "failed", "cancelled", "annotated"].includes(ch.stage);

              return (
                <div
                  key={ch.chapter_id}
                  className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5 space-y-2.5"
                >
                  <div className="flex items-center justify-between gap-2 text-sm">
                    <span className="truncate font-medium">
                      #{String(ch.chapter_index).padStart(3, "0")} {ch.title}
                    </span>
                    <div className="flex shrink-0 items-center gap-1.5">
                      {ch.inflight_count > 0 && (
                        <span className="rounded-md bg-[var(--nv-canvas)] px-1.5 py-0.5 text-[10px] tabular-nums text-[var(--nv-text-muted)]">
                          在途 {ch.inflight_count}
                        </span>
                      )}
                      <span
                        className={`rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${
                          (QUEUE_STATE_META[ch.stage]?.tone) ||
                          "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                        }`}
                      >
                        {ch.stage_label}
                      </span>
                    </div>
                  </div>

                  {/* 三轨进度条：LLM 批注 + Fish 语音 + 广播级母带 */}
                  <div className="grid grid-cols-1 gap-2 md:grid-cols-3">
                    <div className="rounded-lg border border-[var(--nv-border)]/70 bg-[var(--nv-surface)] px-2.5 py-2 space-y-1.5">
                      <div className="flex items-center justify-between gap-1 text-[11px]">
                        <span className="inline-flex items-center gap-1 font-medium text-[var(--nv-text)]">
                          <Terminal className="h-3 w-3 text-[var(--nv-primary)]" />
                          LLM 批注
                        </span>
                        <div className="flex items-center gap-1.5 tabular-nums">
                          <span className="text-[10px] text-[var(--nv-text-muted)]">
                            {ch.llm_total > 0 ? `${ch.llm_done}/${ch.llm_total} 块` : "—"}
                            {ch.llm_tokens > 0 ? ` · ${formatCompact(ch.llm_tokens)} tok` : ""}
                          </span>
                          <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${llmBadge.cls}`}>
                            {llmBadge.label}
                          </span>
                        </div>
                      </div>
                      <div className="h-1.5 overflow-hidden rounded-full bg-[var(--nv-canvas)]">
                        <div
                          className={`h-full rounded-full transition-all duration-300 ${
                            ch.llm_status === "paused"
                              ? "bg-amber-500"
                              : ch.llm_status === "failed"
                                ? "bg-red-500"
                                : "bg-[var(--nv-primary)]"
                          }`}
                          style={{ width: `${llmPct}%` }}
                        />
                      </div>
                    </div>

                    <div className="rounded-lg border border-[var(--nv-border)]/70 bg-[var(--nv-surface)] px-2.5 py-2 space-y-1.5">
                      <div className="flex items-center justify-between gap-1 text-[11px]">
                        <span className="inline-flex items-center gap-1 font-medium text-[var(--nv-text)]">
                          <AudioLines className="h-3 w-3 text-cyan-500" />
                          Fish 语音
                        </span>
                        <div className="flex items-center gap-1.5 tabular-nums">
                          <span className="text-[10px] text-[var(--nv-text-muted)]">
                            {ch.synth_total > 0 ? `${ch.synth_done}/${ch.synth_total} 句` : "—"}
                            {ch.fish_chars > 0 ? ` · ${ch.fish_chars.toLocaleString()} 字` : ""}
                          </span>
                          <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${synthBadge.cls}`}>
                            {synthBadge.label}
                          </span>
                        </div>
                      </div>
                      <div className="h-1.5 overflow-hidden rounded-full bg-[var(--nv-canvas)]">
                        <div
                          className={`h-full rounded-full transition-all duration-300 ${
                            ch.synth_status === "paused"
                              ? "bg-amber-500"
                              : ch.synth_status === "failed"
                                ? "bg-red-500"
                                : "bg-cyan-500"
                          }`}
                          style={{ width: `${synthPct}%` }}
                        />
                      </div>
                    </div>

                    <div className="rounded-lg border border-[var(--nv-border)]/70 bg-[var(--nv-surface)] px-2.5 py-2 space-y-1.5">
                      <div className="flex items-center justify-between gap-1 text-[11px]">
                        <span className="inline-flex items-center gap-1 font-medium text-[var(--nv-text)]">
                          <Cpu className="h-3 w-3 text-emerald-500" />
                          广播级母带
                        </span>
                        <div className="flex items-center gap-1.5 tabular-nums">
                          <span className="truncate max-w-[110px] text-[10px] text-[var(--nv-text-muted)]">
                            {ch.export_status === "running"
                              ? `${ch.export_stage_label || "处理中"} ${exportPct}%`
                              : ch.export_status === "done"
                                ? "100%"
                                : "—"}
                          </span>
                          <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${exportBadge.cls}`}>
                            {exportBadge.label}
                          </span>
                        </div>
                      </div>
                      <div className="h-1.5 overflow-hidden rounded-full bg-[var(--nv-canvas)]">
                        <div
                          className={`h-full rounded-full transition-all duration-300 ${
                            ch.export_status === "paused"
                              ? "bg-amber-500"
                              : ch.export_status === "failed"
                                ? "bg-red-500"
                                : "bg-emerald-500"
                          }`}
                          style={{ width: `${exportPct}%` }}
                        />
                      </div>
                    </div>
                  </div>

                  {/* 底部状态明细与单章独立控制 */}
                  <div className="flex items-center justify-between gap-2 text-xs text-[var(--nv-text-muted)]">
                    <div className="flex min-w-0 items-center gap-2">
                      {(ch.visual_total ?? 0) > 0 && (
                        <span className="shrink-0 rounded bg-indigo-500/12 px-1.5 py-0.5 text-[10px] font-medium text-indigo-500">
                          分镜：{ch.visual_done ?? 0}/{ch.visual_total}
                        </span>
                      )}
                      <span
                        className="truncate"
                        title={
                          ch.export_status === "running" && ch.export_detail
                            ? ch.export_detail
                            : ch.detail
                        }
                      >
                        {ch.export_status === "running" && ch.export_detail
                          ? `${ch.export_detail} (${exportPct}%)`
                          : ch.detail}
                      </span>
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      {isActive && ch.control_state === "paused" && (
                        <button
                          onClick={() => sendControl(snap.queue_id, "resume", ch.chapter_id)}
                          className="font-medium text-[var(--nv-primary)] hover:underline"
                        >
                          继续
                        </button>
                      )}
                      {isActive && ch.control_state === "running" && (
                        <button
                          onClick={() => sendControl(snap.queue_id, "pause", ch.chapter_id)}
                          className="hover:text-[var(--nv-warning)]"
                        >
                          暂停
                        </button>
                      )}
                      {isActive && (
                        <button
                          onClick={() => sendControl(snap.queue_id, "cancel", ch.chapter_id)}
                          className="hover:text-[var(--nv-danger)]"
                        >
                          中止
                        </button>
                      )}
                      {isResumable && (
                        <button
                          onClick={() => retryChapters(snap, [ch.chapter_id])}
                          className="inline-flex items-center gap-1 rounded-lg bg-[var(--nv-primary-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--nv-primary)] hover:bg-[var(--nv-primary)] hover:text-white"
                        >
                          <RotateCw className="h-3 w-3" />
                          继续 / 重试
                        </button>
                      )}
                    </div>
                  </div>
                </div>
              );
            })
          )}
        </div>

        {/* 右侧 LLM + Fish 双 Tab 实时请求监控 */}
        <div className="flex flex-col overflow-hidden bg-[var(--nv-canvas)]/50">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--nv-border)] px-3.5 py-2.5">
            <div className="flex items-center gap-1 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-0.5">
              <button
                onClick={() => setTraceTab("llm")}
                className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                  traceTab === "llm"
                    ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                    : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                }`}
              >
                <Terminal className="h-3.5 w-3.5" />
                LLM ({llmInflightCount > 0 ? `${llmInflightCount}/` : ""}
                {scopedLlmTraces.length})
              </button>
              <button
                onClick={() => setTraceTab("fish")}
                className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                  traceTab === "fish"
                    ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                    : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                }`}
              >
                <AudioLines className="h-3.5 w-3.5" />
                Fish ({fishInflightCount > 0 ? `${fishInflightCount}/` : ""}
                {scopedFishTraces.length})
              </button>
              <button
                onClick={() => setTraceTab("image")}
                className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                  traceTab === "image"
                    ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                    : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                }`}
              >
                <ImageIcon className="h-3.5 w-3.5" />
                生图 ({imageInflightCount > 0 ? `${imageInflightCount}/` : ""}
                {scopedImageTraces.length})
              </button>
            </div>

            <div className="flex items-center gap-1.5">
              {queues.length > 1 && (
                <button
                  onClick={() => setTraceScope((s) => (s === "queue" ? "all" : "queue"))}
                  className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2 py-1 text-[11px] text-[var(--nv-text-muted)] hover:border-[var(--nv-primary)] hover:text-[var(--nv-text)]"
                  title="切换仅查看当前选中队列或全部队列请求"
                >
                  {traceScope === "queue" ? "当前队列" : "全部队列"}
                </button>
              )}
              <button
                onClick={() =>
                  void clearTraces(traceTab, traceScope === "queue" ? snap?.queue_id ?? null : null)
                }
                title="清空当前列表"
                className="rounded-lg p-1.5 text-[var(--nv-text-muted)] hover:bg-[var(--nv-surface)] hover:text-[var(--nv-text)]"
              >
                <Trash2 className="h-3.5 w-3.5" />
              </button>
            </div>
          </div>

          <div className="flex-1 overflow-y-auto p-3 space-y-2 font-mono text-[11px]">
            {traceTab === "image" ? (
              scopedImageTraces.length === 0 ? (
                <div className="py-12 text-center font-sans text-xs text-[var(--nv-text-muted)]">
                  暂无生图 API 请求记录
                </div>
              ) : (
                [...scopedImageTraces].reverse().map((ev) => {
                  const st = TRACE_STATUS_BADGE[ev.status] ?? {
                    label: ev.status,
                    cls: "bg-slate-500/10 text-slate-500",
                  };
                  return (
                    <div
                      key={`${ev.queue_id}-${ev.request_id}`}
                      className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-2.5 space-y-1"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate font-sans text-xs font-semibold">
                          {ev.step_label || "分镜出图"}
                        </span>
                        <span
                          className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${st.cls}`}
                        >
                          {st.label}
                          {ev.attempt > 1 ? ` #${ev.attempt}` : ""}
                        </span>
                      </div>
                      <div className="flex flex-wrap items-center gap-x-2 text-[10px] text-[var(--nv-text-muted)]">
                        <span>{ev.model}</span>
                        <span>· 参考图 {ev.ref_count} 张</span>
                        <span>· {ev.uses_proxy ? `代理 ${ev.proxy_url}` : "直连"}</span>
                        {ev.latency_ms > 0 && <span>· {ev.latency_ms} ms</span>}
                      </div>
                      {ev.message && (
                        <div
                          className={`line-clamp-2 font-sans text-[11px] ${
                            ev.status === "failed"
                              ? "text-[var(--nv-danger)]"
                              : "text-[var(--nv-text-muted)]"
                          }`}
                        >
                          {ev.message}
                        </div>
                      )}
                    </div>
                  );
                })
              )
            ) : traceTab === "fish" ? (
              scopedFishTraces.length === 0 ? (
                <div className="py-12 text-center font-sans text-xs text-[var(--nv-text-muted)]">
                  暂无 Fish Audio 语音请求记录
                </div>
              ) : (
                [...scopedFishTraces].reverse().map((ev) => {
                  const st = TRACE_STATUS_BADGE[ev.status] ?? {
                    label: ev.status,
                    cls: "bg-slate-500/10 text-slate-500",
                  };
                  return (
                    <div
                      key={`${ev.queue_id}-${ev.request_id}`}
                      className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-2.5 space-y-1"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate font-sans text-xs font-semibold">
                          {ev.step_label}
                        </span>
                        <span
                          className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${st.cls}`}
                        >
                          {st.label}
                          {ev.attempt > 1 ? ` #${ev.attempt}` : ""}
                        </span>
                      </div>
                      {ev.text_preview && (
                        <div className="truncate font-sans text-[11px] text-[var(--nv-text)]/85">
                          “{ev.text_preview}”
                        </div>
                      )}
                      <div className="flex flex-wrap items-center gap-x-2 text-[10px] text-[var(--nv-text-muted)]">
                        <span>{ev.model}</span>
                        <span>· {ev.uses_proxy ? `代理 ${ev.proxy_url}` : "直连"}</span>
                        {ev.latency_ms > 0 && <span>· {ev.latency_ms} ms</span>}
                        {ev.audio_bytes > 0 && (
                          <span>· {(ev.audio_bytes / 1024).toFixed(1)} KB</span>
                        )}
                      </div>
                      {ev.message && ev.status === "failed" && (
                        <div className="line-clamp-2 font-sans text-[11px] text-[var(--nv-danger)]">
                          {ev.message}
                        </div>
                      )}
                    </div>
                  );
                })
              )
            ) : scopedLlmTraces.length === 0 ? (
              <div className="py-12 text-center font-sans text-xs text-[var(--nv-text-muted)]">
                暂无 LLM 批注请求记录
              </div>
            ) : (
              [...scopedLlmTraces].reverse().map((ev) => {
                const st = TRACE_STATUS_BADGE[ev.status] ?? {
                  label: ev.status,
                  cls: "bg-slate-500/10 text-slate-500",
                };
                return (
                  <div
                    key={`${ev.queue_id}-${ev.request_id}`}
                    className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-2.5 space-y-1"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate font-sans text-xs font-semibold">
                        {ev.step_label || ev.stage}
                      </span>
                      <span
                        className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${st.cls}`}
                      >
                        {st.label}
                        {ev.attempt > 1 ? ` #${ev.attempt}` : ""}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center gap-x-2 text-[10px] text-[var(--nv-text-muted)]">
                      <span>{ev.model}</span>
                      <span>· {ev.uses_proxy ? `代理 ${ev.proxy_url}` : "直连"}</span>
                      {ev.latency_ms > 0 && <span>· {ev.latency_ms}ms</span>}
                      {(ev.prompt_tokens > 0 || ev.completion_tokens > 0) && (
                        <span>
                          · in:{ev.prompt_tokens} (cache:{ev.cached_tokens}) out:{ev.completion_tokens}
                        </span>
                      )}
                    </div>
                    {ev.message && ev.status === "failed" && (
                      <div className="line-clamp-2 font-sans text-[11px] text-[var(--nv-danger)]">
                        {ev.message}
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

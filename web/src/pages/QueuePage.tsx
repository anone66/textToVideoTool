import { useState } from "react";
import {
  Activity,
  AudioLines,
  Cpu,
  Pause,
  Play,
  Radio,
  RotateCw,
  Square,
  Terminal,
  Trash2,
} from "lucide-react";
import { api } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { WorkflowMode } from "@/types/models";

const QUEUE_STATE_META: Record<string, { label: string; tone: string; pulse?: boolean }> = {
  idle: { label: "空闲", tone: "bg-slate-500/10 text-slate-500" },
  running: { label: "运行中", tone: "bg-blue-500/15 text-blue-500", pulse: true },
  pausing: { label: "等待暂停", tone: "bg-amber-500/15 text-amber-500", pulse: true },
  paused: { label: "已暂停", tone: "bg-amber-500/20 text-amber-600" },
  cancelling: { label: "等待中止", tone: "bg-orange-500/15 text-orange-500", pulse: true },
  cancelled: { label: "已中止", tone: "bg-slate-500/15 text-slate-500" },
  done: { label: "已完成", tone: "bg-emerald-500/15 text-emerald-600" },
};

const TRACE_STATUS_BADGE: Record<string, { label: string; cls: string }> = {
  sending: { label: "请求中", cls: "bg-blue-500/15 text-blue-500" },
  retrying: { label: "重试中", cls: "bg-amber-500/15 text-amber-500" },
  done: { label: "成功", cls: "bg-emerald-500/15 text-emerald-600" },
  failed: { label: "失败", cls: "bg-red-500/15 text-red-500" },
};

export function QueuePage() {
  const {
    activeProject,
    pipelineSnapshot,
    llmTraces,
    fishTraces,
    pipelineRunning,
    setPipelineRunning,
    refreshActiveProject,
    refreshProxyRoutes,
    clearTraces,
    notify,
  } = useAppStore();

  const [traceTab, setTraceTab] = useState<"fish" | "llm">("fish");

  const snap = pipelineSnapshot;
  const effectiveState = pipelineRunning
    ? snap?.queue_state || "running"
    : snap?.queue_state && snap.queue_state !== "running"
    ? snap.queue_state
    : snap
    ? "done"
    : "idle";
  const stateMeta = QUEUE_STATE_META[effectiveState] ?? QUEUE_STATE_META.idle;
  const inflight = snap?.inflight_requests ?? 0;

  // 收集可断点续传/重试的未完成章节（失败 / 暂停 / 已中止）
  const resumableChapterIds = (snap?.chapters ?? [])
    .filter((c) => ["failed", "paused", "cancelled"].includes(c.stage))
    .map((c) => c.chapter_id);

  const sendControl = async (action: "pause" | "resume" | "cancel", chapterId?: string) => {
    try {
      if (action === "resume") {
        await refreshProxyRoutes();
      }
      await api.controlPipeline(action, chapterId ?? null);
      notify(
        "info",
        action === "pause"
          ? "已发送暂停指令（等待在途请求自然完成后立即暂停）"
          : action === "resume"
          ? "已刷新代理并恢复队列执行"
          : "已发送软中止指令（不再发起新请求，保留已缓存进度）"
      );
    } catch (err) {
      notify("error", `控制指令失败：${String(err)}`);
    }
  };

  const retryChapters = async (chapterIds: string[]) => {
    if (chapterIds.length === 0 || pipelineRunning) return;
    await refreshProxyRoutes();
    setPipelineRunning(true);
    try {
      const mode: WorkflowMode =
        (snap?.workflow_mode as WorkflowMode) ||
        activeProject?.book.workflow_mode ||
        "auto";
      await api.startPipeline({
        chapter_ids: chapterIds,
        workflow_mode: mode,
        force_reannotate: false,
        bypass_cache: false,
      });
      await refreshActiveProject();
      notify("success", `已完成 ${chapterIds.length} 个章节的断点续传`);
    } catch (err) {
      notify("error", `续传执行异常：${String(err)}`);
    } finally {
      setPipelineRunning(false);
    }
  };

  const fishInflight = fishTraces.filter((e) => e.status === "sending" || e.status === "retrying").length;
  const llmInflight = llmTraces.filter((e) => e.status === "sending" || e.status === "retrying").length;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* 顶部单一状态机控制栏 + 三阶段概览 */}
      <div className="border-b border-[var(--nv-border)] px-6 py-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2.5">
              <h1 className="text-lg font-semibold">三阶段流式并发队列看板</h1>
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
            </div>
            <p className="mt-1 truncate text-xs text-[var(--nv-text-muted)]">
              {snap ? snap.summary_text : "当前无运行中任务，请在「章节管理」勾选章节启动。"}
            </p>
          </div>

          {/* 单一清晰状态机按钮（根据队列状态动态切换，绝不同时出现“暂停”与“继续”） */}
          <div className="flex shrink-0 items-center gap-2">
            {pipelineRunning ? (
              <>
                {effectiveState === "running" && (
                  <button
                    onClick={() => sendControl("pause")}
                    title="等待当前进行中的请求自然完成后立即暂停，不丢失已生成内容"
                    className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3.5 py-1.5 text-xs font-medium transition hover:border-[var(--nv-warning)] hover:text-[var(--nv-warning)]"
                  >
                    <Pause className="h-3.5 w-3.5" />
                    暂停队列
                  </button>
                )}

                {effectiveState === "pausing" && (
                  <button
                    disabled
                    className="inline-flex items-center gap-1.5 rounded-xl border border-amber-500/40 bg-amber-500/10 px-3.5 py-1.5 text-xs font-medium text-amber-600 opacity-80"
                  >
                    <Pause className="h-3.5 w-3.5" />
                    {inflight > 0 ? `等待暂停 (${inflight})...` : "正在暂停..."}
                  </button>
                )}

                {effectiveState === "paused" && (
                  <button
                    onClick={() => sendControl("resume")}
                    title="自动刷新最新网络代理并从当前断点继续执行剩余任务"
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
                    正在收尾...
                  </button>
                )}

                <button
                  onClick={() => sendControl("cancel")}
                  className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-danger)]/40 px-3.5 py-1.5 text-xs font-medium text-[var(--nv-danger)] transition hover:bg-[var(--nv-danger)] hover:text-white"
                >
                  <Square className="h-3.5 w-3.5" />
                  {effectiveState === "cancelling" ? "确认中止" : "中止队列"}
                </button>
              </>
            ) : (
              resumableChapterIds.length > 0 && (
                <button
                  onClick={() => retryChapters(resumableChapterIds)}
                  title="已合成片段 100% 命中缓存跳过，仅继续执行未完成部分"
                  className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-1.5 text-xs font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)]"
                >
                  <RotateCw className="h-3.5 w-3.5" />
                  恢复 / 重试未完成 ({resumableChapterIds.length})
                </button>
              )
            )}
          </div>
        </div>

        <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
          <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
            <div className="flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
              <span className="inline-flex items-center gap-1.5 font-medium">
                <Activity className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
                ① LLM 并发批注池
              </span>
              <span className="font-semibold tabular-nums text-[var(--nv-text)]">
                {snap?.annotate_done_chapters ?? 0} / {snap?.annotate_total_chapters ?? 0}
              </span>
            </div>
            <p className="mt-1.5 truncate text-[11px] text-[var(--nv-text-muted)]">
              {snap?.role_extract_detail || "多块上下文滑动窗口 · 100% 原文零改动校验"}
            </p>
          </div>

          <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
            <div className="flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
              <span className="inline-flex items-center gap-1.5 font-medium">
                <Radio className="h-3.5 w-3.5 text-cyan-500" />
                ② Fish Audio 限流合成池
              </span>
              <span className="font-semibold tabular-nums text-[var(--nv-text)]">
                {snap?.synth_done_chapters ?? 0} / {snap?.synth_total_chapters ?? 0}
              </span>
            </div>
            <p className="mt-1.5 truncate text-[11px] text-[var(--nv-text-muted)]">
              在途请求：{inflight} · 断网自动暂停并在恢复后一键无缝续传
            </p>
          </div>

          <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
            <div className="flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
              <span className="inline-flex items-center gap-1.5 font-medium">
                <Cpu className="h-3.5 w-3.5 text-emerald-500" />
                ③ 纯 Rust 广播级母带池
              </span>
              <span className="font-semibold tabular-nums text-[var(--nv-text)]">
                {snap?.export_done_chapters ?? 0} / {snap?.export_total_chapters ?? 0}
              </span>
            </div>
            <p className="mt-1.5 truncate text-[11px] text-[var(--nv-text-muted)]">
              双遍 EBU R128 (-16 LUFS) + -1.5 dBTP 真峰值限幅 + BGM 自动闪避
            </p>
          </div>
        </div>
      </div>

      {/* 下半部：左侧章节进度矩阵 + 右侧 Fish / LLM 双 Tab 实时请求追踪 */}
      <div className="grid min-h-0 flex-1 grid-cols-1 divide-y divide-[var(--nv-border)] lg:grid-cols-[1fr_430px] lg:divide-x lg:divide-y-0">
        <div className="overflow-y-auto p-5 space-y-2.5">
          {!snap || snap.chapters.length === 0 ? (
            <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
              队列空闲
            </div>
          ) : (
            snap.chapters.map((ch) => {
              const pct =
                ch.progress_total > 0
                  ? Math.round((ch.progress_done / ch.progress_total) * 100)
                  : 0;
              const isResumable =
                !pipelineRunning && ["failed", "paused", "cancelled"].includes(ch.stage);
              const isActive =
                pipelineRunning && !["done", "failed", "cancelled", "annotated"].includes(ch.stage);
              return (
                <div
                  key={ch.chapter_id}
                  className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5"
                >
                  <div className="flex items-center justify-between gap-2 text-sm">
                    <span className="truncate font-medium">
                      #{String(ch.chapter_index).padStart(3, "0")} {ch.title}
                    </span>
                    <span className="shrink-0 rounded-full bg-[var(--nv-primary-soft)] px-2.5 py-0.5 text-[11px] font-semibold text-[var(--nv-primary)]">
                      {ch.stage_label}
                    </span>
                  </div>
                  <div className="mt-2 h-1.5 overflow-hidden rounded-full bg-[var(--nv-canvas)]">
                    <div
                      className="h-full rounded-full bg-[var(--nv-primary)] transition-all"
                      style={{ width: `${ch.stage === "done" ? 100 : pct}%` }}
                    />
                  </div>
                  <div className="mt-1.5 flex items-center justify-between gap-2 text-xs text-[var(--nv-text-muted)]">
                    <span className="truncate" title={ch.detail}>
                      {ch.detail}
                    </span>
                    <div className="flex shrink-0 items-center gap-2">
                      {isActive && ch.control_state === "paused" && (
                        <button
                          onClick={() => sendControl("resume", ch.chapter_id)}
                          className="font-medium text-[var(--nv-primary)] hover:underline"
                        >
                          继续
                        </button>
                      )}
                      {isActive && ch.control_state === "running" && (
                        <button
                          onClick={() => sendControl("pause", ch.chapter_id)}
                          className="hover:text-[var(--nv-warning)]"
                        >
                          暂停
                        </button>
                      )}
                      {isActive && (
                        <button
                          onClick={() => sendControl("cancel", ch.chapter_id)}
                          className="hover:text-[var(--nv-danger)]"
                        >
                          中止
                        </button>
                      )}
                      {isResumable && (
                        <button
                          onClick={() => retryChapters([ch.chapter_id])}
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

        {/* 右侧 Fish + LLM 双 Tab 实时请求列表 */}
        <div className="flex flex-col overflow-hidden bg-[var(--nv-canvas)]/50">
          <div className="flex items-center justify-between gap-2 border-b border-[var(--nv-border)] px-3.5 py-2.5">
            <div className="flex items-center gap-1 rounded-xl bg-[var(--nv-surface)] p-0.5 border border-[var(--nv-border)]">
              <button
                onClick={() => setTraceTab("fish")}
                className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                  traceTab === "fish"
                    ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                    : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                }`}
              >
                <AudioLines className="h-3.5 w-3.5" />
                Fish 请求 ({fishInflight > 0 ? `${fishInflight}/` : ""}{fishTraces.length})
              </button>
              <button
                onClick={() => setTraceTab("llm")}
                className={`inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1 text-xs font-medium transition ${
                  traceTab === "llm"
                    ? "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                    : "text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                }`}
              >
                <Terminal className="h-3.5 w-3.5" />
                LLM 请求 ({llmInflight > 0 ? `${llmInflight}/` : ""}{llmTraces.length})
              </button>
            </div>
            <button
              onClick={() => void clearTraces(traceTab)}
              title="清空当前列表"
              className="rounded-lg p-1.5 text-[var(--nv-text-muted)] hover:bg-[var(--nv-surface)] hover:text-[var(--nv-text)]"
            >
              <Trash2 className="h-3.5 w-3.5" />
            </button>
          </div>

          <div className="flex-1 overflow-y-auto p-3 space-y-2 font-mono text-[11px]">
            {traceTab === "fish" ? (
              fishTraces.length === 0 ? (
                <div className="py-12 text-center font-sans text-xs text-[var(--nv-text-muted)]">
                  暂无 Fish Audio 语音请求记录（发起合成或试听后实时显示）
                </div>
              ) : (
                [...fishTraces].reverse().map((ev, i) => {
                  const st = TRACE_STATUS_BADGE[ev.status] ?? {
                    label: ev.status,
                    cls: "bg-slate-500/10 text-slate-500",
                  };
                  return (
                    <div
                      key={`${ev.request_id}-${i}`}
                      className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-2.5 space-y-1"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate font-sans text-xs font-semibold">
                          {ev.step_label}
                        </span>
                        <span className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${st.cls}`}>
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
            ) : llmTraces.length === 0 ? (
              <div className="py-12 text-center font-sans text-xs text-[var(--nv-text-muted)]">
                暂无 LLM 批注请求记录
              </div>
            ) : (
              [...llmTraces].reverse().map((ev, i) => {
                const st = TRACE_STATUS_BADGE[ev.status] ?? {
                  label: ev.status,
                  cls: "bg-slate-500/10 text-slate-500",
                };
                return (
                  <div
                    key={`${ev.request_id}-${ev.attempt}-${i}`}
                    className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-2.5 space-y-1"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="truncate font-sans text-xs font-semibold">
                        {ev.step_label || ev.stage}
                      </span>
                      <span className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${st.cls}`}>
                        {st.label}
                      </span>
                    </div>
                    <div className="text-[10px] text-[var(--nv-text-muted)]">
                      {ev.model} · {ev.uses_proxy ? `代理 ${ev.proxy_url}` : "直连"} · {ev.latency_ms}ms · in:
                      {ev.prompt_tokens} (cache:{ev.cached_tokens}) out:{ev.completion_tokens}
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

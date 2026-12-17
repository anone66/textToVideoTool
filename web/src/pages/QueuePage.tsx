import { Activity, Cpu, Pause, Play, Radio, Square, Terminal } from "lucide-react";
import { api } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";

export function QueuePage() {
  const { pipelineSnapshot, llmTraces, pipelineRunning, notify } = useAppStore();

  const sendControl = async (action: "pause" | "resume" | "cancel", chapterId?: string) => {
    try {
      await api.controlPipeline(action, chapterId ?? null);
      notify(
        "info",
        action === "pause"
          ? "已发送优雅暂停指令（将在途请求完成后暂停）"
          : action === "resume"
          ? "已恢复队列执行"
          : "已发送软中止指令"
      );
    } catch (err) {
      notify("error", `控制指令失败：${String(err)}`);
    }
  };

  const snap = pipelineSnapshot;

  return (
    <div className="flex h-full flex-col overflow-hidden">
      {/* 顶部控制与三阶段概览 */}
      <div className="border-b border-[var(--nv-border)] px-6 py-4 space-y-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h1 className="text-lg font-semibold">三阶段流式并发队列看板</h1>
            <p className="text-xs text-[var(--nv-text-muted)]">
              {snap ? snap.summary_text : "当前无运行中的合成任务，请在「章节管理」勾选章节启动。"}
            </p>
          </div>
          <div className="flex items-center gap-2">
            <button
              onClick={() => sendControl("pause")}
              disabled={!pipelineRunning}
              className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-warning)] disabled:opacity-40"
            >
              <Pause className="h-3.5 w-3.5" />
              优雅暂停
            </button>
            <button
              onClick={() => sendControl("resume")}
              disabled={!pipelineRunning}
              className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)] disabled:opacity-40"
            >
              <Play className="h-3.5 w-3.5" />
              继续
            </button>
            <button
              onClick={() => sendControl("cancel")}
              disabled={!pipelineRunning}
              className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-danger)]/40 px-3 py-1.5 text-xs font-medium text-[var(--nv-danger)] hover:bg-[var(--nv-danger)] hover:text-white disabled:opacity-40"
            >
              <Square className="h-3.5 w-3.5" />
              软中止
            </button>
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
              {snap?.role_extract_detail || "支持多块上下文滑动窗口与 100% 原文零改动校验"}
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
              在途请求：{snap?.inflight_requests ?? 0} · 自动 429 指数退避与 SHA-256 断点续传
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

      {/* 下半部：章节进度列表 + LLM 实时追踪日志 */}
      <div className="grid min-h-0 flex-1 grid-cols-1 divide-y divide-[var(--nv-border)] lg:grid-cols-[1fr_380px] lg:divide-x lg:divide-y-0">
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
                  <div className="mt-1.5 flex items-center justify-between text-xs text-[var(--nv-text-muted)]">
                    <span className="truncate">{ch.detail}</span>
                    {pipelineRunning && ch.stage !== "done" && ch.stage !== "failed" && (
                      <div className="flex shrink-0 gap-1.5">
                        <button
                          onClick={() => sendControl("pause", ch.chapter_id)}
                          className="hover:text-[var(--nv-warning)]"
                        >
                          暂停
                        </button>
                        <button
                          onClick={() => sendControl("cancel", ch.chapter_id)}
                          className="hover:text-[var(--nv-danger)]"
                        >
                          中止
                        </button>
                      </div>
                    )}
                  </div>
                </div>
              );
            })
          )}
        </div>

        {/* 右侧 LLM 实时追踪抽屉 */}
        <div className="flex flex-col overflow-hidden bg-[var(--nv-canvas)]/50">
          <div className="flex items-center gap-2 border-b border-[var(--nv-border)] px-4 py-3 text-xs font-semibold">
            <Terminal className="h-3.5 w-3.5 text-[var(--nv-primary)]" />
            LLM 请求实时追踪 ({llmTraces.length})
          </div>
          <div className="flex-1 overflow-y-auto p-3 space-y-2 font-mono text-[11px]">
            {llmTraces.length === 0 ? (
              <div className="py-10 text-center text-[var(--nv-text-muted)]">
                暂无请求记录
              </div>
            ) : (
              [...llmTraces].reverse().map((ev, i) => (
                <div
                  key={`${ev.request_id}-${ev.attempt}-${i}`}
                  className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] p-2.5 space-y-1"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate font-semibold">{ev.step_label || ev.stage}</span>
                    <span
                      className={
                        ev.status === "done"
                          ? "text-[var(--nv-success)]"
                          : ev.status === "failed"
                          ? "text-[var(--nv-danger)]"
                          : "text-[var(--nv-primary)]"
                      }
                    >
                      {ev.status}
                    </span>
                  </div>
                  <div className="text-[var(--nv-text-muted)]">
                    {ev.model} · {ev.latency_ms}ms · in:{ev.prompt_tokens} (cache:{ev.cached_tokens}) out:{ev.completion_tokens}
                  </div>
                  {ev.message && (
                    <div className="truncate text-[var(--nv-text-muted)]">{ev.message}</div>
                  )}
                </div>
              ))
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

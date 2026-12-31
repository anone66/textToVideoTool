import { useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AppWindow,
  CheckCircle2,
  Cpu,
  Film,
  Image as ImageIcon,
  Layers,
  Minimize2,
  Power,
  Radio,
  Sparkles,
  UserRound,
} from "lucide-react";
import { api, isTauriRuntime } from "@/lib/tauri";
import type {
  TrayPopoverState,
  TrayProgressSummary,
  TrayStageProgress,
  TrayTaskProgress,
} from "@/types/models";

const STATE_BADGE: Record<string, { label: string; dot: string; badge: string }> = {
  idle: {
    label: "空闲",
    dot: "bg-slate-400",
    badge: "bg-slate-500/10 text-slate-500",
  },
  running: {
    label: "运行中",
    dot: "bg-blue-500 animate-pulse",
    badge: "bg-blue-500/15 text-blue-500",
  },
  pausing: {
    label: "暂停中",
    dot: "bg-amber-500 animate-pulse",
    badge: "bg-amber-500/15 text-amber-600 dark:text-amber-400",
  },
  paused: {
    label: "已暂停",
    dot: "bg-amber-500",
    badge: "bg-amber-500/18 text-amber-600 dark:text-amber-400",
  },
  cancelling: {
    label: "中止中",
    dot: "bg-orange-500 animate-pulse",
    badge: "bg-orange-500/15 text-orange-600 dark:text-orange-400",
  },
  cancelled: {
    label: "已中止",
    dot: "bg-slate-400",
    badge: "bg-slate-500/15 text-slate-500",
  },
  done: {
    label: "已完成",
    dot: "bg-emerald-500",
    badge: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
  },
  failed: {
    label: "异常",
    dot: "bg-red-500",
    badge: "bg-red-500/15 text-red-500",
  },
};

const STAGE_STYLE: Record<
  string,
  { icon: typeof Activity; iconCls: string; barCls: string }
> = {
  llm: { icon: Activity, iconCls: "text-[var(--nv-primary)]", barCls: "bg-[var(--nv-primary)]" },
  tts: { icon: Radio, iconCls: "text-cyan-500", barCls: "bg-cyan-500" },
  mastering: { icon: Cpu, iconCls: "text-emerald-500", barCls: "bg-emerald-500" },
  visual: { icon: ImageIcon, iconCls: "text-violet-500", barCls: "bg-violet-500" },
  character_sheet: { icon: UserRound, iconCls: "text-amber-500", barCls: "bg-amber-500" },
  video_export: { icon: Film, iconCls: "text-rose-500", barCls: "bg-rose-500" },
};

const STAGE_STATUS_LABEL: Record<string, string> = {
  idle: "空闲",
  pending: "待执行",
  running: "进行中",
  paused: "已暂停",
  done: "已完成",
  failed: "失败",
  cancelled: "已中止",
  skipped: "已跳过",
};

const EMPTY_SUMMARY: TrayProgressSummary = {
  global_state: "idle",
  has_active_tasks: false,
  running_count: 0,
  paused_count: 0,
  active_task_count: 0,
  overall_percent: 0,
  inflight_total: 0,
  showing_recent_completed: false,
  aggregate_stages: [],
  tasks: [],
};

function buildBrowserPreviewState(): TrayPopoverState {
  const params = new URLSearchParams(window.location.search);
  const theme = params.get("theme") === "dark" ? "dark" : "light";
  const preview = params.get("preview") ?? "idle";

  if (preview === "multi") {
    const task1: TrayTaskProgress = {
      task_no: 1,
      kind: "pipeline",
      state: "running",
      overall_percent: 76,
      inflight_total: 5,
      role_extract_status: "done",
      stages: [
        {
          key: "llm",
          label: "LLM 批注",
          status: "done",
          percent: 100,
          done: 24,
          total: 24,
          unit: "块",
          inflight: 0,
          concurrency: 0,
          active: true,
        },
        {
          key: "tts",
          label: "语音合成",
          status: "running",
          percent: 78,
          done: 94,
          total: 120,
          unit: "句",
          inflight: 4,
          concurrency: 0,
          active: true,
        },
        {
          key: "mastering",
          label: "母带导出",
          status: "running",
          percent: 45,
          done: 0,
          total: 0,
          unit: "",
          inflight: 1,
          concurrency: 2,
          active: true,
        },
      ],
    };
    const task2: TrayTaskProgress = {
      task_no: 2,
      kind: "pipeline",
      state: "paused",
      overall_percent: 32,
      inflight_total: 0,
      role_extract_status: "done",
      stages: [
        {
          key: "llm",
          label: "LLM 批注",
          status: "paused",
          percent: 40,
          done: 8,
          total: 20,
          unit: "块",
          inflight: 0,
          concurrency: 0,
          active: true,
        },
        {
          key: "tts",
          label: "语音合成",
          status: "paused",
          percent: 25,
          done: 15,
          total: 60,
          unit: "句",
          inflight: 0,
          concurrency: 0,
          active: true,
        },
        {
          key: "mastering",
          label: "母带导出",
          status: "pending",
          percent: 0,
          done: 0,
          total: 0,
          unit: "",
          inflight: 0,
          concurrency: 2,
          active: true,
        },
      ],
    };
    const task3: TrayTaskProgress = {
      task_no: 3,
      kind: "storyboard_visual",
      state: "running",
      overall_percent: 50,
      inflight_total: 1,
      role_extract_status: "idle",
      stages: [
        {
          key: "visual",
          label: "分镜生图",
          status: "running",
          percent: 50,
          done: 6,
          total: 12,
          unit: "镜",
          inflight: 1,
          concurrency: 0,
          active: true,
        },
      ],
    };
    return {
      theme,
      main_visible: false,
      pinned: true,
      summary: {
        global_state: "running",
        has_active_tasks: true,
        running_count: 2,
        paused_count: 1,
        active_task_count: 3,
        overall_percent: 53,
        inflight_total: 6,
        showing_recent_completed: false,
        aggregate_stages: [
          {
            key: "llm",
            label: "LLM 批注",
            status: "paused",
            percent: 73,
            done: 32,
            total: 44,
            unit: "块",
            inflight: 0,
            concurrency: 0,
            active: true,
          },
          {
            key: "tts",
            label: "语音合成",
            status: "running",
            percent: 61,
            done: 109,
            total: 180,
            unit: "句",
            inflight: 4,
            concurrency: 0,
            active: true,
          },
          {
            key: "mastering",
            label: "母带导出",
            status: "running",
            percent: 23,
            done: 0,
            total: 0,
            unit: "",
            inflight: 1,
            concurrency: 4,
            active: true,
          },
          {
            key: "visual",
            label: "分镜生图",
            status: "running",
            percent: 50,
            done: 6,
            total: 12,
            unit: "镜",
            inflight: 1,
            concurrency: 0,
            active: true,
          },
        ],
        tasks: [task1, task2, task3],
      },
    };
  }

  return {
    theme,
    main_visible: false,
    pinned: false,
    summary: EMPTY_SUMMARY,
  };
}

function StageRow({ stage }: { stage: TrayStageProgress }) {
  const style = STAGE_STYLE[stage.key] ?? STAGE_STYLE.llm;
  const Icon = style.icon;
  const statusLabel = STAGE_STATUS_LABEL[stage.status] ?? stage.status;
  const pct = Math.max(0, Math.min(100, Math.round(stage.percent)));

  const metricText =
    stage.total > 0 && stage.unit
      ? `${stage.done}/${stage.total} ${stage.unit} · ${pct}%`
      : `${pct}%`;

  const inflightMeta =
    stage.key === "mastering"
      ? stage.inflight > 0
        ? stage.concurrency > 0
          ? `并行 ${stage.inflight}/${stage.concurrency}`
          : `并行 ${stage.inflight}`
        : null
      : stage.inflight > 0
        ? stage.concurrency > 0
          ? `在途 ${stage.inflight}/${stage.concurrency}`
          : `在途 ${stage.inflight}`
        : null;

  return (
    <div className="rounded-lg border border-[var(--nv-border)]/80 bg-[var(--nv-surface-elevated)] px-2.5 py-2">
      <div className="flex items-center justify-between gap-2 text-[11px]">
        <div className="flex min-w-0 items-center gap-1.5">
          <Icon className={`h-3.5 w-3.5 shrink-0 ${style.iconCls}`} />
          <span className="truncate font-medium text-[var(--nv-text)]">{stage.label}</span>
          <span className="shrink-0 rounded bg-[var(--nv-canvas)] px-1.5 py-0.5 text-[10px] text-[var(--nv-text-muted)]">
            {statusLabel}
          </span>
        </div>
        <span className="shrink-0 font-semibold tabular-nums text-[var(--nv-text)]">
          {metricText}
        </span>
      </div>
      <div className="mt-1.5 flex items-center gap-2">
        <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-[var(--nv-canvas)]">
          <div
            className={`h-full rounded-full transition-all duration-300 ${
              stage.status === "failed"
                ? "bg-[var(--nv-danger)]"
                : stage.status === "paused"
                  ? "bg-amber-500"
                  : style.barCls
            }`}
            style={{ width: `${pct}%` }}
          />
        </div>
        {inflightMeta && (
          <span className="shrink-0 text-[10px] tabular-nums text-[var(--nv-text-muted)]">
            {inflightMeta}
          </span>
        )}
      </div>
    </div>
  );
}

export function TrayPopoverApp() {
  const [popoverState, setPopoverState] = useState<TrayPopoverState>(() =>
    isTauriRuntime()
      ? {
          summary: EMPTY_SUMMARY,
          theme: "light",
          main_visible: false,
          pinned: false,
        }
      : buildBrowserPreviewState()
  );
  const [selectedTaskNo, setSelectedTaskNo] = useState<"all" | number>("all");
  const rootRef = useRef<HTMLDivElement | null>(null);
  const lastMeasuredHeightRef = useRef<number>(0);

  // 跟随主应用深浅主题
  useEffect(() => {
    document.documentElement.setAttribute(
      "data-theme",
      popoverState.theme === "dark" ? "dark" : "light"
    );
  }, [popoverState.theme]);

  // 订阅后端脱敏进度推送 + 拉取首帧状态
  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;

    void api
      .getTrayPopoverState()
      .then((initial) => {
        if (!disposed) setPopoverState(initial);
      })
      .catch(() => {});

    void api
      .onTrayProgress((next) => {
        if (!disposed) setPopoverState(next);
      })
      .then((u) => {
        if (disposed) {
          u();
        } else {
          unlisten = u;
        }
      })
      .catch(() => {});

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  const summary = popoverState.summary;

  // 若当前选中的匿名任务已结束消失，自动回切到「全部汇总」
  useEffect(() => {
    if (selectedTaskNo === "all") return;
    const stillExists = summary.tasks.some((t) => t.task_no === selectedTaskNo);
    if (!stillExists || summary.tasks.length <= 1) {
      setSelectedTaskNo("all");
    }
  }, [summary.tasks, selectedTaskNo]);

  // Escape 键随时关闭固定态托盘面板（防止 Windows 前台锁影响失焦自动关闭）
  useEffect(() => {
    if (!isTauriRuntime()) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        void api.hideTrayPopover().catch(() => {});
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  // 自适应窗口高度并通知 Rust 重新贴合任务栏对齐
  useEffect(() => {
    if (!isTauriRuntime()) return;
    const el = rootRef.current;
    if (!el) return;

    const syncHeight = () => {
      const h = Math.ceil(el.getBoundingClientRect().height);
      if (h > 0 && Math.abs(h - lastMeasuredHeightRef.current) >= 2) {
        lastMeasuredHeightRef.current = h;
        void api.resizeTrayPopover(h).catch(() => {});
      }
    };

    syncHeight();
    const ro = new ResizeObserver(syncHeight);
    ro.observe(el);
    return () => ro.disconnect();
  }, [popoverState, selectedTaskNo]);

  const selectedTask: TrayTaskProgress | null = useMemo(() => {
    if (selectedTaskNo === "all") return null;
    return summary.tasks.find((t) => t.task_no === selectedTaskNo) ?? null;
  }, [summary.tasks, selectedTaskNo]);

  const displayState = selectedTask ? selectedTask.state : summary.global_state;
  const displayPercent = selectedTask ? selectedTask.overall_percent : summary.overall_percent;
  const displayInflight = selectedTask ? selectedTask.inflight_total : summary.inflight_total;
  const displayStages = selectedTask ? selectedTask.stages : summary.aggregate_stages;
  const stateMeta = STATE_BADGE[displayState] ?? STATE_BADGE.idle;

  const isMultiTask = summary.has_active_tasks && summary.tasks.length > 1;
  const roleExtracting = selectedTask
    ? selectedTask.role_extract_status === "running"
    : summary.tasks.some((t) => t.role_extract_status === "running");

  const subtitleText = useMemo(() => {
    if (!summary.has_active_tasks) {
      if (summary.showing_recent_completed) {
        return displayState === "failed"
          ? "最近任务存在异常"
          : displayState === "cancelled"
            ? "最近任务已中止"
            : "最近任务已完成";
      }
      return "暂无后台进行中任务";
    }
    if (selectedTask) {
      return `任务 #${selectedTask.task_no} · ${stateMeta.label}${
        displayInflight > 0 ? ` · 在途 ${displayInflight}` : ""
      }`;
    }
    if (isMultiTask) {
      const parts = [];
      if (summary.running_count > 0) parts.push(`${summary.running_count} 运行`);
      if (summary.paused_count > 0) parts.push(`${summary.paused_count} 暂停`);
      return `共 ${summary.active_task_count} 个任务（${parts.join(" · ")}）${
        displayInflight > 0 ? ` · 在途 ${displayInflight}` : ""
      }`;
    }
    return `1 个活跃任务${displayInflight > 0 ? ` · 在途 ${displayInflight}` : ""}`;
  }, [
    summary.has_active_tasks,
    summary.showing_recent_completed,
    summary.running_count,
    summary.paused_count,
    summary.active_task_count,
    displayState,
    selectedTask,
    stateMeta.label,
    displayInflight,
    isMultiTask,
  ]);

  return (
    <div
      className="min-h-screen w-full bg-[var(--nv-surface)] text-[var(--nv-text)] select-none"
      onMouseEnter={() => {
        if (isTauriRuntime()) void api.setTrayPopoverPointerState(true).catch(() => {});
      }}
      onMouseLeave={() => {
        if (isTauriRuntime()) void api.setTrayPopoverPointerState(false).catch(() => {});
      }}
    >
      <div
        ref={rootRef}
        className="flex w-full flex-col border border-[var(--nv-border)] bg-[var(--nv-surface)]"
      >
        {/* 顶部总体进度头 */}
        <div className="flex items-center justify-between gap-2 border-b border-[var(--nv-border)] px-3.5 py-2.5">
          <div className="flex min-w-0 items-center gap-2">
            <span className={`h-2 w-2 shrink-0 rounded-full ${stateMeta.dot}`} />
            <span className="truncate text-xs font-semibold tracking-tight">后台进度</span>
            <span className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-semibold ${stateMeta.badge}`}>
              {stateMeta.label}
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {roleExtracting && (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--nv-primary-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--nv-primary)]">
                <Sparkles className="h-2.5 w-2.5" />
                角色抽取
              </span>
            )}
            {(summary.has_active_tasks || summary.showing_recent_completed) && (
              <span className="text-sm font-bold tabular-nums text-[var(--nv-primary)]">
                {displayPercent}%
              </span>
            )}
          </div>
        </div>

        {/* 主体：M1 多任务切换条 + 总进度条 + 各部分详细进度 */}
        <div className="space-y-2.5 px-3.5 py-3">
          {isMultiTask && (
            <div className="flex items-center gap-1.5 overflow-x-auto pb-0.5">
              <button
                type="button"
                onClick={() => setSelectedTaskNo("all")}
                className={`inline-flex shrink-0 items-center gap-1 rounded-lg border px-2 py-1 text-[10px] font-medium transition ${
                  selectedTaskNo === "all"
                    ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                    : "border-[var(--nv-border)] bg-[var(--nv-canvas)] text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                }`}
              >
                <Layers className="h-2.5 w-2.5" />
                <span>全部汇总</span>
              </button>
              {summary.tasks.map((t) => {
                const active = selectedTaskNo === t.task_no;
                const tMeta = STATE_BADGE[t.state] ?? STATE_BADGE.idle;
                return (
                  <button
                    key={t.task_no}
                    type="button"
                    onClick={() => setSelectedTaskNo(t.task_no)}
                    className={`inline-flex shrink-0 items-center gap-1 rounded-lg border px-2 py-1 text-[10px] font-medium tabular-nums transition ${
                      active
                        ? "border-[var(--nv-primary)] bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]"
                        : "border-[var(--nv-border)] bg-[var(--nv-canvas)] text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
                    }`}
                  >
                    <span className={`h-1.5 w-1.5 rounded-full ${tMeta.dot}`} />
                    <span>任务 #{t.task_no}</span>
                    <span className="opacity-80">{t.overall_percent}%</span>
                  </button>
                );
              })}
            </div>
          )}

          {summary.has_active_tasks || summary.showing_recent_completed ? (
            <>
              <div>
                <div className="mb-1 flex items-center justify-between text-[11px] text-[var(--nv-text-muted)]">
                  <span className="truncate">{subtitleText}</span>
                  <span className="shrink-0 tabular-nums font-medium text-[var(--nv-text)]">
                    {displayPercent}%
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--nv-canvas)]">
                  <div
                    className={`h-full rounded-full transition-all duration-300 ${
                      displayState === "paused"
                        ? "bg-amber-500"
                        : displayState === "failed"
                          ? "bg-[var(--nv-danger)]"
                          : displayState === "done"
                            ? "bg-emerald-500"
                            : "bg-[var(--nv-primary)]"
                    }`}
                    style={{ width: `${Math.max(0, Math.min(100, displayPercent))}%` }}
                  />
                </div>
              </div>

              <div className="max-h-[250px] space-y-1.5 overflow-y-auto pr-0.5">
                {displayStages.map((st) => (
                  <StageRow key={st.key} stage={st} />
                ))}
              </div>
            </>
          ) : (
            <div className="flex flex-col items-center justify-center gap-1.5 rounded-xl border border-dashed border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] py-5 text-center">
              <CheckCircle2 className="h-5 w-5 text-[var(--nv-text-muted)]/70" />
              <div className="text-xs font-medium text-[var(--nv-text)]">当前空闲</div>
              <div className="text-[11px] text-[var(--nv-text-muted)]">暂无后台进行中任务</div>
            </div>
          )}
        </div>

        {/* 底部极简窗口控制栏 */}
        <div className="flex items-center justify-between gap-2 border-t border-[var(--nv-border)] bg-[var(--nv-canvas)]/70 px-3 py-2">
          {popoverState.main_visible ? (
            <button
              type="button"
              onClick={() => void api.hideToTray().catch(() => {})}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--nv-text)] transition hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)]"
            >
              <Minimize2 className="h-3.5 w-3.5" />
              <span>隐藏到托盘</span>
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void api.showMainFromTray().catch(() => {})}
              className="inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg bg-[var(--nv-primary)] px-2.5 py-1.5 text-xs font-medium text-white shadow-xs transition hover:bg-[var(--nv-primary-hover)]"
            >
              <AppWindow className="h-3.5 w-3.5" />
              <span>显示主窗口</span>
            </button>
          )}
          <button
            type="button"
            onClick={() => void api.quitApp().catch(() => {})}
            className="inline-flex items-center justify-center gap-1 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--nv-text-muted)] transition hover:border-[var(--nv-danger)]/50 hover:bg-red-500/10 hover:text-[var(--nv-danger)]"
          >
            <Power className="h-3.5 w-3.5" />
            <span>退出</span>
          </button>
        </div>
      </div>
    </div>
  );
}

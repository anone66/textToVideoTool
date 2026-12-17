import { useMemo, useState } from "react";
import {
  CheckSquare,
  Download,
  FileEdit,
  Play,
  RefreshCw,
  RotateCcw,
  Sparkles,
  Square,
} from "lucide-react";
import { api, pickDirectory } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { ChapterStatus, WorkflowMode } from "@/types/models";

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
    searchQuery,
    refreshActiveProject,
    openReviewChapter,
    playPlaylist,
    setNav,
    setPipelineRunning,
    notify,
  } = useAppStore();

  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [filterStatus, setFilterStatus] = useState<string>("all");
  const [busy, setBusy] = useState(false);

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

  if (!activeProject) {
    return (
      <div className="flex h-full items-center justify-center text-sm text-[var(--nv-text-muted)]">
        请先在首页打开或新建一个小说项目。
      </div>
    );
  }

  const toggleOne = (id: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const toggleAll = () => {
    if (selected.size === filtered.length && filtered.length > 0) {
      setSelected(new Set());
    } else {
      setSelected(new Set(filtered.map((c) => c.id)));
    }
  };

  const runSelected = async (mode: WorkflowMode, forceReannotate = false) => {
    const ids = Array.from(selected);
    if (ids.length === 0) {
      notify("warning", "请先勾选至少一个章节");
      return;
    }
    setNav("queue");
    setPipelineRunning(true);
    try {
      await api.startPipeline({
        chapter_ids: ids,
        workflow_mode: mode,
        force_reannotate: forceReannotate,
        bypass_cache: forceReannotate,
      });
      await refreshActiveProject();
      notify("success", `已完成 ${ids.length} 个章节的处理调度`);
    } catch (err) {
      notify("error", `流水线执行异常：${String(err)}`);
    } finally {
      setPipelineRunning(false);
    }
  };

  const handleReset = async () => {
    const ids = Array.from(selected);
    if (ids.length === 0) return;
    if (!confirm(`确定重置所选 ${ids.length} 个章节（清空标注与缓存以全新重跑）？`)) return;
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
      notify("success", `已结构化导出 ${count} 章成品音频至：${dir}`);
    } catch (err) {
      notify("error", `导出失败：${String(err)}`);
    } finally {
      setBusy(false);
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
        <div className="flex items-center gap-3">
          <h1 className="text-lg font-semibold">{activeProject.book.title}</h1>
          <select
            value={filterStatus}
            onChange={(e) => setFilterStatus(e.target.value)}
            className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-2.5 py-1 text-xs outline-none"
          >
            <option value="all">全部状态 ({chapters.length})</option>
            <option value="raw">未处理</option>
            <option value="annotated">待审校</option>
            <option value="done">已完成</option>
            <option value="failed">失败</option>
          </select>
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
            批量导出 MP3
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

      {/* 表头 */}
      <div className="grid grid-cols-[44px_76px_1fr_92px_100px_148px] items-center border-b border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-6 py-2.5 text-xs font-medium text-[var(--nv-text-muted)]">
        <button onClick={toggleAll} className="flex items-center justify-center">
          {selected.size === filtered.length && filtered.length > 0 ? (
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

      {/* 列表体 */}
      <div className="flex-1 overflow-y-auto divide-y divide-[var(--nv-border)]">
        {filtered.map((ch) => {
          const isSel = selected.has(ch.id);
          const meta = STATUS_META[ch.status] ?? STATUS_META.raw;
          return (
            <div
              key={ch.id}
              className={`grid grid-cols-[44px_76px_1fr_92px_100px_148px] items-center px-6 py-3 text-sm transition hover:bg-[var(--nv-canvas)]/70 ${
                isSel ? "bg-[var(--nv-primary-soft)]/35" : ""
              }`}
            >
              <button onClick={() => toggleOne(ch.id)} className="flex items-center justify-center">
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
              <div>
                <span className={`inline-block rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${meta.tone}`}>
                  {meta.label}
                </span>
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
  );
}

import { BookOpen, FolderOpen, Plus, Sparkles, Trash2 } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { api } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";

export function HomePage() {
  const {
    projects,
    activeProject,
    openProject,
    clearActiveProjectIfDeleted,
    refreshProjects,
    setNav,
    setShowNewProjectDialog,
    confirmAction,
    notify,
    bootstrap,
  } = useAppStore(
    useShallow((s) => ({
      projects: s.projects,
      activeProject: s.activeProject,
      openProject: s.openProject,
      clearActiveProjectIfDeleted: s.clearActiveProjectIfDeleted,
      refreshProjects: s.refreshProjects,
      setNav: s.setNav,
      setShowNewProjectDialog: s.setShowNewProjectDialog,
      confirmAction: s.confirmAction,
      notify: s.notify,
      bootstrap: s.bootstrap,
    }))
  );

  const handleDelete = async (id: string, title: string) => {
    const confirmed = await confirmAction({
      title: `删除项目《${title}》？`,
      description: "将移除项目数据库与临时缓存；已导出的成品 MP3 音频目录仍会被安全保留。",
      confirmLabel: "确认删除",
      tone: "danger",
    });
    if (!confirmed) return;
    try {
      await api.deleteProject(id, true);
      clearActiveProjectIfDeleted(id);
      await refreshProjects();
      notify("success", `已删除项目《${title}》`);
    } catch (err) {
      notify("error", `删除失败：${String(err)}`);
    }
  };

  return (
    <div className="flex h-full flex-col overflow-y-auto p-6">
      <div className="flex flex-wrap items-center justify-between gap-4 pb-5 border-b border-[var(--nv-border)]">
        <div>
          <h1 className="text-xl font-semibold tracking-tight">有声书项目书架</h1>
          <p className="mt-1 text-sm text-[var(--nv-text-muted)]">
            Rust + Tauri v2 · 纯 Rust 广播级双遍 EBU R128 母带引擎 ·{" "}
            {bootstrap?.is_portable_mode === false ? "数据目录：" : "便携数据目录："}
            <span className="font-mono text-xs">{bootstrap?.data_dir ?? "./data"}</span>
          </p>
        </div>
        <button
          onClick={() => setShowNewProjectDialog(true)}
          className="inline-flex items-center gap-2 rounded-xl bg-[var(--nv-primary)] px-4 py-2.5 text-sm font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)]"
        >
          <Plus className="h-4 w-4" />
          导入新小说
        </button>
      </div>

      {projects.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center py-16 text-center">
          <div className="flex h-16 w-16 items-center justify-center rounded-2xl bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]">
            <Sparkles className="h-8 w-8" />
          </div>
          <h2 className="mt-4 text-lg font-semibold">开始你的第一部有声小说</h2>
          <p className="mt-1.5 max-w-md text-sm text-[var(--nv-text-muted)]">
            支持自动识别简中网文编码与分章、DeepSeek 原文零改动剧本标注、Fish Audio 免费/付费多角色配音与广播级 BGM 自动闪避混音。
          </p>
          <button
            onClick={() => setShowNewProjectDialog(true)}
            className="mt-5 inline-flex items-center gap-2 rounded-xl bg-[var(--nv-primary)] px-5 py-2.5 text-sm font-medium text-white shadow-sm hover:bg-[var(--nv-primary-hover)]"
          >
            <Plus className="h-4 w-4" />
            新建小说项目
          </button>
        </div>
      ) : (
        <div className="mt-6 grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
          {projects.map((p) => {
            const pct =
              p.chapter_count > 0 ? Math.round((p.done_count / p.chapter_count) * 100) : 0;
            const isCurrent = activeProject?.book.id === p.id;
            return (
              <div
                key={p.id}
                className={`group flex flex-col justify-between rounded-2xl border p-5 transition hover:shadow-md ${
                  isCurrent
                    ? "border-[var(--nv-primary)] bg-[var(--nv-surface-elevated)]"
                    : "border-[var(--nv-border)] bg-[var(--nv-surface)]"
                }`}
              >
                <div>
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0">
                      <h3 className="truncate text-base font-semibold">{p.title}</h3>
                      <p className="mt-0.5 text-xs text-[var(--nv-text-muted)]">
                        {p.author || "未填写作者"} · 更新于 {p.updated_at.slice(0, 10)}
                      </p>
                    </div>
                    <span className="shrink-0 rounded-full bg-[var(--nv-primary-soft)] px-2.5 py-0.5 text-[11px] font-semibold text-[var(--nv-primary)]">
                      {p.fish_model}
                    </span>
                  </div>

                  <div className="mt-4 space-y-1.5">
                    <div className="flex items-center justify-between text-xs">
                      <span className="text-[var(--nv-text-muted)]">
                        已完成 {p.done_count} / {p.chapter_count} 章
                      </span>
                      <span className="font-semibold tabular-nums">{pct}%</span>
                    </div>
                    <div className="h-2 overflow-hidden rounded-full bg-[var(--nv-canvas)]">
                      <div
                        className="h-full rounded-full bg-[var(--nv-primary)] transition-all"
                        style={{ width: `${pct}%` }}
                      />
                    </div>
                  </div>

                  <div className="mt-3.5 grid grid-cols-3 gap-2 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)]/70 px-2.5 py-2 text-[11px]">
                    <div className="min-w-0">
                      <div className="text-[10px] text-[var(--nv-text-muted)]">全书正文</div>
                      <div className="truncate font-semibold tabular-nums">
                        {(p.total_chars ?? 0).toLocaleString()} 字
                      </div>
                    </div>
                    <div className="min-w-0">
                      <div className="text-[10px] text-[var(--nv-text-muted)]">累计 Token</div>
                      <div className="truncate font-semibold tabular-nums text-[var(--nv-primary)]">
                        {(p.llm_total_tokens ?? 0).toLocaleString()}
                      </div>
                    </div>
                    <div className="min-w-0">
                      <div className="text-[10px] text-[var(--nv-text-muted)]">语音字符</div>
                      <div className="truncate font-semibold tabular-nums">
                        {(p.fish_chars ?? 0).toLocaleString()}
                      </div>
                    </div>
                  </div>
                </div>

                <div className="mt-5 flex items-center justify-between pt-3 border-t border-[var(--nv-border)]">
                  <span className="inline-flex items-center gap-1 rounded-lg bg-[var(--nv-canvas)] px-2 py-1 text-[11px] text-[var(--nv-text-muted)]">
                    <BookOpen className="h-3 w-3" />
                    {p.workflow_mode === "auto" ? "全自动模式" : "审校模式"}
                  </span>

                  <div className="flex items-center gap-1.5">
                    <button
                      onClick={() => handleDelete(p.id, p.title)}
                      className="rounded-lg p-1.5 text-[var(--nv-text-muted)] opacity-0 transition group-hover:opacity-100 hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-danger)]"
                      title="删除项目"
                    >
                      <Trash2 className="h-4 w-4" />
                    </button>
                    <button
                      onClick={async () => {
                        await openProject(p.id);
                        setNav("chapters");
                      }}
                      className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary-soft)] px-3 py-1.5 text-xs font-semibold text-[var(--nv-primary)] transition hover:bg-[var(--nv-primary)] hover:text-white"
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                      {isCurrent ? "进入工作台" : "打开项目"}
                    </button>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

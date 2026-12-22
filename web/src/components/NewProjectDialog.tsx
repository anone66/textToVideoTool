import { useEffect, useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import { BookPlus, FileText, Sparkles, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { UiSelect } from "@/components/ui";
import { api, pickFile } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";
import type { ImportPreviewResult, WorkflowMode } from "@/types/models";

export function NewProjectDialog() {
  const {
    showNewProjectDialog,
    setShowNewProjectDialog,
    bootstrap,
    config,
    openProject,
    refreshProjects,
    setNav,
    notify,
  } = useAppStore(
    useShallow((s) => ({
      showNewProjectDialog: s.showNewProjectDialog,
      setShowNewProjectDialog: s.setShowNewProjectDialog,
      bootstrap: s.bootstrap,
      config: s.config,
      openProject: s.openProject,
      refreshProjects: s.refreshProjects,
      setNav: s.setNav,
      notify: s.notify,
    }))
  );

  const [title, setTitle] = useState("");
  const [author, setAuthor] = useState("");
  const [filePath, setFilePath] = useState("");
  const [workflowMode, setWorkflowMode] = useState<WorkflowMode>(
    config?.default_workflow_mode ?? "auto"
  );
  const [fishModel, setFishModel] = useState(config?.fish.model ?? "s3-pro-free");
  const [chapterPattern, setChapterPattern] = useState("");
  const [preview, setPreview] = useState<ImportPreviewResult | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (showNewProjectDialog && config) {
      setWorkflowMode(config.default_workflow_mode ?? "auto");
      setFishModel(config.fish.model ?? "s3-pro-free");
    }
  }, [showNewProjectDialog, config]);

  const handleChooseFile = async () => {
    const picked = await pickFile([{ name: "简体中文小说 TXT", extensions: ["txt"] }]);
    if (!picked) return;
    setFilePath(picked);
    if (!title.trim()) {
      const base = picked.split(/[\\/]/).pop()?.replace(/\.txt$/i, "") ?? "";
      setTitle(base);
    }
    setBusy(true);
    try {
      const res = await api.previewImportTxt({
        filePath: picked,
        chapterPattern: chapterPattern.trim() || null,
      });
      setPreview(res);
    } catch (err) {
      notify("error", `分章预览失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleRePreview = async () => {
    if (!filePath) return;
    setBusy(true);
    try {
      const res = await api.previewImportTxt({
        filePath,
        chapterPattern: chapterPattern.trim() || null,
      });
      setPreview(res);
    } catch (err) {
      notify("error", `正则预览失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleCreate = async () => {
    if (!title.trim()) {
      notify("warning", "请填写小说项目名称");
      return;
    }
    setBusy(true);
    try {
      const book = await api.createProject({
        title: title.trim(),
        author: author.trim(),
        workflow_mode: workflowMode,
        fish_model: fishModel,
        file_path: filePath || null,
        drafts: preview?.drafts ?? [],
      });
      await refreshProjects();
      await openProject(book.id);
      setShowNewProjectDialog(false);
      setNav("chapters");
      notify("success", `已创建项目《${book.title}》（导入 ${preview?.total_chapters ?? 0} 章）`);
      setTitle("");
      setAuthor("");
      setFilePath("");
      setPreview(null);
    } catch (err) {
      notify("error", `创建项目失败：${String(err)}`);
    } finally {
      setBusy(false);
    }
  };

  const fishModels = bootstrap?.fish_models ?? [
    { id: "s3-pro-free", label: "s3-pro-free（推荐免费）", is_free: true },
  ];

  return (
    <Dialog.Root
      open={showNewProjectDialog}
      onOpenChange={(open) => {
        if (!busy) setShowNewProjectDialog(open);
      }}
    >
      <Dialog.Portal>
        <Dialog.Overlay className="nv-overlay-animate fixed inset-0 z-50 bg-black/45 backdrop-blur-[2px]" />
        <Dialog.Content className="nv-popover-animate fixed top-1/2 left-1/2 z-[55] flex max-h-[88vh] w-[92vw] max-w-2xl -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface)] text-[var(--nv-text)] outline-none">
          <div className="flex items-center justify-between border-b border-[var(--nv-border)] px-6 py-4">
            <div className="flex items-center gap-2.5">
              <div className="flex h-8 w-8 items-center justify-center rounded-xl bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]">
                <BookPlus className="h-4 w-4" />
              </div>
              <div>
                <Dialog.Title className="text-base font-semibold">新建小说有声化项目</Dialog.Title>
                <Dialog.Description className="text-xs text-[var(--nv-text-muted)]">
                  自动识别 UTF-8 / GB18030 / GBK 编码并智能分章清洗
                </Dialog.Description>
              </div>
            </div>
            <button
              onClick={() => setShowNewProjectDialog(false)}
              className="rounded-lg p-1.5 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

        <div className="flex-1 space-y-4 overflow-y-auto px-6 py-5">
          <div className="grid grid-cols-2 gap-4">
            <label className="space-y-1.5 text-sm">
              <span className="font-medium">项目 / 书名 *</span>
              <input
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder="例如：雪中悍刀行"
                className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
              />
            </label>
            <label className="space-y-1.5 text-sm">
              <span className="font-medium">作者（写入 MP3 ID3 标签）</span>
              <input
                value={author}
                onChange={(e) => setAuthor(e.target.value)}
                placeholder="选填"
                className="w-full rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] px-3 py-2 text-sm outline-none focus:border-[var(--nv-primary)]"
              />
            </label>
          </div>

          <div className="grid grid-cols-2 gap-4">
            <div className="space-y-1.5 text-sm">
              <span className="block font-medium">工作流模式</span>
              <UiSelect
                value={workflowMode}
                onValueChange={(v) => setWorkflowMode(v as WorkflowMode)}
                className="w-full"
                options={[
                  {
                    value: "auto",
                    label: "全自动模式",
                    description: "标注 → 合成 → 母带导出一步到位",
                  },
                  {
                    value: "review",
                    label: "审校模式",
                    description: "标注后停在剧本审校页供精修",
                  },
                ]}
              />
            </div>
            <div className="space-y-1.5 text-sm">
              <span className="block font-medium">Fish Audio 合成模型</span>
              <UiSelect
                value={fishModel}
                onValueChange={setFishModel}
                className="w-full"
                options={fishModels.map((m) => ({
                  value: m.id,
                  label: m.label || m.id,
                  badge: m.is_free ? "免费" : undefined,
                }))}
              />
            </div>
          </div>

          <div className="space-y-2 rounded-xl border border-dashed border-[var(--nv-border)] bg-[var(--nv-canvas)] p-4">
            <div className="flex items-center justify-between gap-3">
              <div className="flex min-w-0 items-center gap-2.5">
                <FileText className="h-5 w-5 shrink-0 text-[var(--nv-primary)]" />
                <div className="min-w-0">
                  <div className="truncate text-sm font-medium">
                    {filePath ? filePath : "选择简体中文小说 TXT 文件"}
                  </div>
                  <div className="text-xs text-[var(--nv-text-muted)]">
                    支持自定义章节正则并即时预览分章结果
                  </div>
                </div>
              </div>
              <button
                onClick={handleChooseFile}
                disabled={busy}
                className="shrink-0 rounded-xl bg-[var(--nv-primary)] px-3.5 py-2 text-xs font-medium text-white transition hover:bg-[var(--nv-primary-hover)] disabled:opacity-50"
              >
                选择 TXT
              </button>
            </div>

            {filePath && (
              <div className="flex items-center gap-2 pt-2">
                <input
                  value={chapterPattern}
                  onChange={(e) => setChapterPattern(e.target.value)}
                  placeholder="留空使用内置网文分章正则（第X章/回/节/序章/番外）"
                  className="flex-1 rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-1.5 text-xs outline-none focus:border-[var(--nv-primary)]"
                />
                <button
                  onClick={handleRePreview}
                  disabled={busy}
                  className="rounded-lg border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-1.5 text-xs font-medium hover:border-[var(--nv-primary)]"
                >
                  重新分章
                </button>
              </div>
            )}
          </div>

          {preview && (
            <div className="rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] p-3.5">
              <div className="mb-2 flex items-center justify-between text-xs">
                <span className="font-semibold text-[var(--nv-primary)]">
                  <Sparkles className="mr-1 inline h-3.5 w-3.5" />
                  已识别 {preview.total_chapters} 章 · 共 {preview.total_chars.toLocaleString()} 字
                </span>
                <span className="rounded-md bg-[var(--nv-canvas)] px-2 py-0.5 text-[var(--nv-text-muted)]">
                  编码：{preview.encoding}
                </span>
              </div>
              <div className="max-h-40 space-y-1 overflow-y-auto pr-1 text-xs">
                {preview.drafts.slice(0, 30).map((d) => (
                  <div
                    key={d.index}
                    className="flex items-center justify-between rounded-lg px-2 py-1 hover:bg-[var(--nv-canvas)]"
                  >
                    <span className="truncate">
                      <span className="mr-2 text-[var(--nv-text-muted)]">
                        {String(d.index).padStart(3, "0")}
                      </span>
                      {d.volume_name ? `[${d.volume_name}] ` : ""}
                      {d.title}
                    </span>
                    <span className="shrink-0 tabular-nums text-[var(--nv-text-muted)]">
                      {d.char_count} 字
                    </span>
                  </div>
                ))}
                {preview.drafts.length > 30 && (
                  <div className="py-1 text-center text-[var(--nv-text-muted)]">
                    … 其余 {preview.drafts.length - 30} 章将在创建后全部导入
                  </div>
                )}
              </div>
            </div>
          )}
        </div>

        <div className="flex items-center justify-end gap-2.5 border-t border-[var(--nv-border)] px-6 py-3.5">
          <button
            onClick={() => setShowNewProjectDialog(false)}
            className="rounded-xl border border-[var(--nv-border)] px-4 py-2 text-sm font-medium text-[var(--nv-text-muted)] hover:bg-[var(--nv-canvas)]"
          >
            取消
          </button>
            <button
              onClick={handleCreate}
              disabled={busy || !title.trim()}
              className="rounded-xl bg-[var(--nv-primary)] px-5 py-2 text-sm font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)] disabled:opacity-50"
            >
              {busy ? "处理中..." : "创建项目"}
            </button>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

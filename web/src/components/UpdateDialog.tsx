import { useState } from "react";
import * as Dialog from "@radix-ui/react-dialog";
import {
  ArrowRight,
  Download,
  ExternalLink,
  Loader2,
  ShieldCheck,
  Sparkles,
  X,
} from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { api, openExternalUrl } from "@/lib/tauri";
import { useAppStore } from "@/store/useAppStore";

export function UpdateDialog() {
  const { showUpdateDialog, setShowUpdateDialog, availableUpdate, notify } = useAppStore(
    useShallow((s) => ({
      showUpdateDialog: s.showUpdateDialog,
      setShowUpdateDialog: s.setShowUpdateDialog,
      availableUpdate: s.availableUpdate,
      notify: s.notify,
    }))
  );
  const [installing, setInstalling] = useState(false);

  if (!availableUpdate) return null;

  const handleInstallOnline = async () => {
    if (!availableUpdate.download_url) {
      if (availableUpdate.html_url) {
        await openExternalUrl(availableUpdate.html_url);
      } else {
        notify("warning", "当前版本未附带便携版下载链接，请前往 Release 页手动下载");
      }
      return;
    }
    setInstalling(true);
    try {
      const [, msg] = await api.downloadAndApplyUpdate(
        availableUpdate.download_url,
        availableUpdate.sha256
      );
      notify("success", msg);
      setShowUpdateDialog(false);
    } catch (err) {
      notify("error", `在线更新失败：${String(err)}`);
    } finally {
      setInstalling(false);
    }
  };

  return (
    <Dialog.Root
      open={showUpdateDialog}
      onOpenChange={(open) => {
        if (!installing) setShowUpdateDialog(open);
      }}
    >
      <Dialog.Portal>
        <Dialog.Overlay className="nv-overlay-animate fixed inset-0 z-[85] bg-black/45 backdrop-blur-[2px]" />
        <Dialog.Content className="nv-popover-animate fixed top-1/2 left-1/2 z-[90] flex max-h-[85vh] w-[92vw] max-w-lg -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface)] text-[var(--nv-text)] outline-none">
          {/* 顶部标题区 */}
          <div className="flex items-start justify-between gap-3 border-b border-[var(--nv-border)] px-6 py-4">
            <div className="flex items-center gap-3">
              <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]">
                <Sparkles className="h-5 w-5" />
              </div>
              <div>
                <Dialog.Title className="text-base font-semibold tracking-tight">
                  {availableUpdate.has_update ? "发现新版本可用" : "当前已是最新版本"}
                </Dialog.Title>
                <div className="mt-1 flex items-center gap-1.5 text-xs">
                  <span className="rounded-md bg-[var(--nv-canvas)] px-2 py-0.5 font-mono text-[var(--nv-text-muted)]">
                    v{availableUpdate.current_version}
                  </span>
                  <ArrowRight className="h-3.5 w-3.5 text-[var(--nv-text-muted)]" />
                  <span className="rounded-md bg-[var(--nv-primary-soft)] px-2 py-0.5 font-mono font-semibold text-[var(--nv-primary)]">
                    v{availableUpdate.latest_version}
                  </span>
                </div>
              </div>
            </div>
            <button
              type="button"
              disabled={installing}
              onClick={() => setShowUpdateDialog(false)}
              className="rounded-lg p-1.5 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)] disabled:opacity-40"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          {/* 更新说明主体 */}
          <div className="flex-1 space-y-4 overflow-y-auto px-6 py-5">
            <div className="flex items-start gap-2.5 rounded-xl border border-emerald-500/25 bg-emerald-500/8 px-3.5 py-2.5 text-xs text-emerald-700 dark:text-emerald-400">
              <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0" />
              <div className="leading-relaxed">
                无损数据更新保障：自动校验 SHA-256 完整性，并严格跳过{" "}
                <code className="rounded bg-black/8 px-1 font-mono dark:bg-white/10">data/</code>{" "}
                目录，项目库、DPAPI 密钥、音频缓存与 BGM 100% 完整保留。
              </div>
            </div>

            {availableUpdate.notes ? (
              <div className="space-y-1.5">
                <div className="text-xs font-semibold text-[var(--nv-text-muted)]">版本更新说明</div>
                <div className="max-h-56 overflow-y-auto rounded-xl border border-[var(--nv-border)] bg-[var(--nv-canvas)] p-3.5 text-xs leading-relaxed whitespace-pre-wrap text-[var(--nv-text)]">
                  {availableUpdate.notes}
                </div>
              </div>
            ) : (
              <p className="text-xs text-[var(--nv-text-muted)]">
                本次更新包含功能优化与问题修复，建议升级体验最新版本。
              </p>
            )}
          </div>

          {/* 底部操作栏 */}
          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--nv-border)] bg-[var(--nv-surface-elevated)] px-6 py-3.5">
            {availableUpdate.html_url ? (
              <button
                type="button"
                disabled={installing}
                onClick={() => void openExternalUrl(availableUpdate.html_url)}
                className="inline-flex items-center gap-1.5 rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)] px-3 py-2 text-xs font-medium text-[var(--nv-text-muted)] transition hover:border-[var(--nv-primary)] hover:text-[var(--nv-primary)] disabled:opacity-40"
              >
                <ExternalLink className="h-3.5 w-3.5" />
                Release 页面
              </button>
            ) : (
              <span />
            )}

            <div className="flex items-center gap-2">
              <button
                type="button"
                disabled={installing}
                onClick={() => setShowUpdateDialog(false)}
                className="rounded-xl border border-[var(--nv-border)] px-3.5 py-2 text-xs font-medium text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)] disabled:opacity-40"
              >
                稍后提醒
              </button>
              {availableUpdate.has_update && (
                <button
                  type="button"
                  disabled={installing}
                  onClick={handleInstallOnline}
                  className="inline-flex items-center gap-1.5 rounded-xl bg-[var(--nv-primary)] px-4 py-2 text-xs font-medium text-white shadow-sm transition hover:bg-[var(--nv-primary-hover)] disabled:opacity-60"
                >
                  {installing ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Download className="h-3.5 w-3.5" />
                  )}
                  {installing ? "下载校验中..." : "一键下载并无损更新"}
                </button>
              )}
            </div>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

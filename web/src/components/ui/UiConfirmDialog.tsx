import * as Dialog from "@radix-ui/react-dialog";
import { AlertTriangle, X } from "lucide-react";

interface UiConfirmDialogProps {
  open: boolean;
  title: string;
  description: string;
  confirmLabel?: string;
  cancelLabel?: string;
  tone?: "primary" | "warning" | "danger";
  onConfirm: () => void;
  onCancel: () => void;
}

export function UiConfirmDialog({
  open,
  title,
  description,
  confirmLabel = "确认",
  cancelLabel = "取消",
  tone = "primary",
  onConfirm,
  onCancel,
}: UiConfirmDialogProps) {
  const iconTone =
    tone === "danger"
      ? "bg-red-500/12 text-[var(--nv-danger)]"
      : tone === "warning"
        ? "bg-amber-500/12 text-[var(--nv-warning)]"
        : "bg-[var(--nv-primary-soft)] text-[var(--nv-primary)]";

  const confirmBtnTone =
    tone === "danger"
      ? "bg-[var(--nv-danger)] hover:opacity-90"
      : tone === "warning"
        ? "bg-[var(--nv-warning)] hover:opacity-90"
        : "bg-[var(--nv-primary)] hover:bg-[var(--nv-primary-hover)]";

  return (
    <Dialog.Root open={open} onOpenChange={(next) => !next && onCancel()}>
      <Dialog.Portal>
        <Dialog.Overlay className="nv-overlay-animate fixed inset-0 z-[90] bg-black/45 backdrop-blur-[2px]" />
        <Dialog.Content className="nv-popover-animate fixed top-1/2 left-1/2 z-[95] w-[92vw] max-w-md -translate-x-1/2 -translate-y-1/2 rounded-2xl border border-[var(--nv-border)] bg-[var(--nv-surface)] p-5 text-[var(--nv-text)] outline-none">
          <div className="flex items-start gap-3.5">
            <div
              className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-xl ${iconTone}`}
            >
              <AlertTriangle className="h-5 w-5" />
            </div>
            <div className="min-w-0 flex-1 pt-0.5">
              <Dialog.Title className="text-base font-semibold tracking-tight">
                {title}
              </Dialog.Title>
              <Dialog.Description className="mt-1.5 text-xs leading-relaxed text-[var(--nv-text-muted)]">
                {description}
              </Dialog.Description>
            </div>
            <button
              type="button"
              onClick={onCancel}
              className="rounded-lg p-1 text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          <div className="mt-5 flex items-center justify-end gap-2">
            <button
              type="button"
              onClick={onCancel}
              className="rounded-xl border border-[var(--nv-border)] px-4 py-2 text-xs font-medium text-[var(--nv-text-muted)] transition hover:bg-[var(--nv-canvas)] hover:text-[var(--nv-text)]"
            >
              {cancelLabel}
            </button>
            <button
              type="button"
              onClick={onConfirm}
              className={`rounded-xl px-4 py-2 text-xs font-medium text-white shadow-sm transition ${confirmBtnTone}`}
            >
              {confirmLabel}
            </button>
          </div>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

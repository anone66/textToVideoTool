import { AlertCircle, CheckCircle2, Info, X } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { useAppStore } from "@/store/useAppStore";

export function ToastHost() {
  const { toasts, dismissToast } = useAppStore(
    useShallow((s) => ({ toasts: s.toasts, dismissToast: s.dismissToast }))
  );
  if (toasts.length === 0) return null;

  return (
    <div className="pointer-events-none fixed right-5 bottom-20 z-[100] flex flex-col gap-2">
      {toasts.map((t) => {
        const accentBorder =
          t.kind === "success"
            ? "border-l-emerald-500"
            : t.kind === "error"
              ? "border-l-red-500"
              : t.kind === "warning"
                ? "border-l-amber-500"
                : "border-l-[var(--nv-primary)]";
        const icon =
          t.kind === "success" ? (
            <CheckCircle2 className="h-4 w-4 text-[var(--nv-success)]" />
          ) : t.kind === "error" || t.kind === "warning" ? (
            <AlertCircle
              className={`h-4 w-4 ${
                t.kind === "error" ? "text-[var(--nv-danger)]" : "text-[var(--nv-warning)]"
              }`}
            />
          ) : (
            <Info className="h-4 w-4 text-[var(--nv-primary)]" />
          );
        return (
          <div
            key={t.id}
            className={`nv-popover-animate pointer-events-auto flex max-w-sm items-start gap-2.5 rounded-xl border border-[var(--nv-border)] border-l-[3px] ${accentBorder} bg-[var(--nv-surface)]/95 px-3.5 py-2.5 text-sm backdrop-blur-md`}
          >
            <span className="mt-0.5 shrink-0">{icon}</span>
            <span className="flex-1 leading-snug">{t.message}</span>
            <button
              onClick={() => dismissToast(t.id)}
              className="text-[var(--nv-text-muted)] hover:text-[var(--nv-text)]"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}

import * as Select from "@radix-ui/react-select";
import { Check, ChevronDown, ChevronUp } from "lucide-react";

export interface UiSelectOption {
  value: string;
  label: string;
  description?: string;
  dotColor?: string;
  badge?: string;
}

interface UiSelectProps {
  value: string;
  onValueChange: (value: string) => void;
  options: UiSelectOption[];
  placeholder?: string;
  size?: "xs" | "sm" | "md";
  surface?: "canvas" | "surface";
  className?: string;
  disabled?: boolean;
}

const EMPTY_SENTINEL = "__nv_empty__";

const SIZE_CLASSES: Record<"xs" | "sm" | "md", string> = {
  xs: "h-7 rounded-lg px-2.5 text-xs gap-1.5",
  sm: "h-8 rounded-xl px-3 text-xs gap-2",
  md: "h-10 rounded-xl px-3.5 text-sm gap-2",
};

export function UiSelect({
  value,
  onValueChange,
  options,
  placeholder = "请选择...",
  size = "md",
  surface = "canvas",
  className = "",
  disabled = false,
}: UiSelectProps) {
  const encodedValue = value === "" ? EMPTY_SENTINEL : value;
  const selectedOption = options.find((o) => o.value === value);

  const bgClass =
    surface === "surface"
      ? "bg-[var(--nv-surface)] hover:bg-[var(--nv-surface-hover)]"
      : "bg-[var(--nv-canvas)] hover:bg-[var(--nv-surface-hover)]";

  return (
    <Select.Root
      value={encodedValue}
      onValueChange={(v) => onValueChange(v === EMPTY_SENTINEL ? "" : v)}
      disabled={disabled}
    >
      <Select.Trigger
        className={`group inline-flex max-w-full items-center justify-between border border-[var(--nv-border)] font-medium text-[var(--nv-text)] outline-none transition duration-150 hover:border-[var(--nv-primary)]/60 focus:border-[var(--nv-primary)] focus:ring-2 focus:ring-[var(--nv-primary)]/20 data-[state=open]:border-[var(--nv-primary)] data-[state=open]:ring-2 data-[state=open]:ring-[var(--nv-primary)]/20 disabled:cursor-not-allowed disabled:opacity-50 ${SIZE_CLASSES[size]} ${bgClass} ${className}`}
      >
        <span className="flex min-w-0 flex-1 items-center gap-2 overflow-hidden">
          {selectedOption?.dotColor && (
            <span
              className="h-2 w-2 shrink-0 rounded-full"
              style={{ backgroundColor: selectedOption.dotColor }}
            />
          )}
          <span className="min-w-0 flex-1 truncate text-left">
            <Select.Value placeholder={placeholder}>
              {selectedOption?.label ?? placeholder}
            </Select.Value>
          </span>
        </span>
        <Select.Icon className="shrink-0 text-[var(--nv-text-muted)] transition-transform duration-150 group-data-[state=open]:rotate-180 group-data-[state=open]:text-[var(--nv-primary)]">
          <ChevronDown className={size === "md" ? "h-4 w-4" : "h-3.5 w-3.5"} />
        </Select.Icon>
      </Select.Trigger>

      <Select.Portal>
        <Select.Content
          position="popper"
          sideOffset={6}
          align="start"
          className="nv-popover-animate z-[80] max-h-72 min-w-[var(--radix-select-trigger-width)] max-w-[360px] overflow-hidden rounded-xl border border-[var(--nv-border)] bg-[var(--nv-surface)]/95 p-1 text-[var(--nv-text)] backdrop-blur-md"
        >
          <Select.ScrollUpButton className="flex h-6 cursor-default items-center justify-center text-[var(--nv-text-muted)]">
            <ChevronUp className="h-3.5 w-3.5" />
          </Select.ScrollUpButton>

          <Select.Viewport className="space-y-0.5 p-0.5">
            {options.map((opt) => {
              const itemVal = opt.value === "" ? EMPTY_SENTINEL : opt.value;
              return (
                <Select.Item
                  key={itemVal}
                  value={itemVal}
                  className="relative flex cursor-pointer select-none items-center justify-between gap-2 rounded-lg py-2 pr-8 pl-2.5 text-xs outline-none transition data-[highlighted]:bg-[var(--nv-primary-soft)] data-[highlighted]:text-[var(--nv-primary)] data-[state=checked]:font-semibold data-[state=checked]:text-[var(--nv-primary)]"
                >
                  <div className="flex min-w-0 items-center gap-2">
                    {opt.dotColor && (
                      <span
                        className="h-2 w-2 shrink-0 rounded-full"
                        style={{ backgroundColor: opt.dotColor }}
                      />
                    )}
                    <div className="min-w-0">
                      <Select.ItemText>{opt.label}</Select.ItemText>
                      {opt.description && (
                        <div className="mt-0.5 whitespace-normal text-[11px] font-normal leading-snug text-[var(--nv-text-muted)]">
                          {opt.description}
                        </div>
                      )}
                    </div>
                  </div>

                  {opt.badge && (
                    <span className="shrink-0 rounded-md bg-[var(--nv-canvas)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--nv-text-muted)]">
                      {opt.badge}
                    </span>
                  )}

                  <Select.ItemIndicator className="absolute right-2.5 inline-flex items-center justify-center text-[var(--nv-primary)]">
                    <Check className="h-3.5 w-3.5" />
                  </Select.ItemIndicator>
                </Select.Item>
              );
            })}
          </Select.Viewport>

          <Select.ScrollDownButton className="flex h-6 cursor-default items-center justify-center text-[var(--nv-text-muted)]">
            <ChevronDown className="h-3.5 w-3.5" />
          </Select.ScrollDownButton>
        </Select.Content>
      </Select.Portal>
    </Select.Root>
  );
}

import * as Slider from "@radix-ui/react-slider";

interface UiSliderProps {
  value: number;
  min: number;
  max: number;
  step?: number;
  onValueChange: (value: number) => void;
  onValueCommit?: (value: number) => void;
  size?: "sm" | "md";
  disabled?: boolean;
  className?: string;
}

export function UiSlider({
  value,
  min,
  max,
  step = 0.1,
  onValueChange,
  onValueCommit,
  size = "md",
  disabled = false,
  className = "",
}: UiSliderProps) {
  const safeMax = max > min ? max : min + 1;
  const clamped = Math.min(Math.max(value, min), safeMax);
  const trackHeight = size === "sm" ? "h-1.5" : "h-2";
  const thumbSize = size === "sm" ? "h-3.5 w-3.5" : "h-4 w-4";

  return (
    <Slider.Root
      value={[clamped]}
      min={min}
      max={safeMax}
      step={step}
      disabled={disabled}
      onValueChange={([v]) => onValueChange(v)}
      onValueCommit={onValueCommit ? ([v]) => onValueCommit(v) : undefined}
      className={`group relative flex w-full touch-none select-none items-center py-1.5 disabled:opacity-50 ${className}`}
    >
      <Slider.Track
        className={`relative w-full grow overflow-hidden rounded-full bg-[var(--nv-border)]/80 ${trackHeight}`}
      >
        <Slider.Range className="absolute h-full rounded-full bg-[var(--nv-primary)] transition-colors" />
      </Slider.Track>
      <Slider.Thumb
        className={`block cursor-pointer rounded-full border-2 border-[var(--nv-primary)] bg-[var(--nv-surface)] shadow-sm outline-none transition-transform duration-150 hover:scale-110 focus-visible:ring-3 focus-visible:ring-[var(--nv-primary)]/30 active:scale-115 ${thumbSize}`}
      />
    </Slider.Root>
  );
}

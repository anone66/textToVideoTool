import * as Switch from "@radix-ui/react-switch";

interface UiSwitchProps {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  disabled?: boolean;
  id?: string;
}

export function UiSwitch({ checked, onCheckedChange, disabled = false, id }: UiSwitchProps) {
  return (
    <Switch.Root
      id={id}
      checked={checked}
      onCheckedChange={onCheckedChange}
      disabled={disabled}
      className="relative inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border border-transparent bg-[var(--nv-border)] p-0.5 transition-colors duration-200 outline-none focus-visible:ring-2 focus-visible:ring-[var(--nv-primary)]/35 data-[state=checked]:bg-[var(--nv-primary)] disabled:cursor-not-allowed disabled:opacity-50"
    >
      <Switch.Thumb className="pointer-events-none block h-5 w-5 rounded-full bg-white shadow-sm transition-transform duration-200 data-[state=checked]:translate-x-5 data-[state=unchecked]:translate-x-0" />
    </Switch.Root>
  );
}

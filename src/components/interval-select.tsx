import { tr, type MessageKey } from "@/lib/i18n";

const INTERVALS = [
  [60, "intervalOneMinute"],
  [120, "intervalTwoMinutes"],
  [300, "interval300"],
  [900, "interval900"],
  [1800, "interval1800"],
  [3600, "interval3600"],
  [0, "intervalManual"],
] as const satisfies ReadonlyArray<readonly [number, MessageKey]>;

interface IntervalSelectProps {
  id: string;
  value: number;
  onChange(value: number): void;
  disabled?: boolean;
  describedBy?: string;
}

/** Preserve an unknown setting until the user explicitly chooses a supported interval. */
export function IntervalSelect({ id, value, onChange, disabled, describedBy }: IntervalSelectProps) {
  const selected = INTERVALS.find(([seconds]) => seconds === value);
  const title = selected ? tr(selected[1]) : `${value}${tr("unsupportedSeconds")}`;
  return (
    <select
      id={id}
      value={value}
      title={title}
      disabled={disabled}
      aria-describedby={describedBy}
      onChange={(event) => onChange(Number(event.target.value))}
    >
      {!selected && (
        <option value={value} disabled>
          {title}
        </option>
      )}
      {INTERVALS.map(([seconds, label]) => (
        <option key={seconds} value={seconds}>
          {tr(label)}
        </option>
      ))}
    </select>
  );
}

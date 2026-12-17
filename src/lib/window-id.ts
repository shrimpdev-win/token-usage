import type { UsageWindow } from "./types";

/** Only the provider can establish that an older ID belongs to a current window. */
export function resolveWindowId(id: string, windows: UsageWindow[]): string {
  if (windows.some((w) => w.id === id)) return id;
  const matches = windows.filter((w) => w.legacyIds?.includes(id));
  return matches.length === 1 ? matches[0]!.id : id;
}

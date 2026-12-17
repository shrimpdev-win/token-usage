import { tr } from "@/lib/i18n";
import { useEffect, useRef } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";

/** Size the layout is designed at (the Fluent flyout); the whole page scales from this. */
export const DESIGN_WIDTH = 400;
/** Frame height before the list has been measured. */
export const DESIGN_HEIGHT = 500;
/** The frame follows the 전체 list's height, within these bounds (design px). */
export const FRAME_MIN = 320;
export const FRAME_MAX = 600;
/** Frame height for a measured 전체 list, clamped to the bounds and the screen. */
export function frameHeightOf(listHeight: number, screenMax = Number.POSITIVE_INFINITY): number {
  const max = Math.max(1, Math.min(FRAME_MAX, screenMax));
  return Math.round(Math.min(max, Math.max(FRAME_MIN, listHeight)));
}

/**
 * Flyout frame: the native window keeps the measured home list’s
 * proportions. The frame height is set by the caller (the 전체 tab's height), so switching
 * tabs never resizes or moves the window; taller tabs scroll inside the frame.
 */
export function useFitToWindow<T extends HTMLElement>(frameHeight: number) {
  const ref = useRef<T>(null);
  useEffect(() => {
    if (!isTauri()) return;
    const measure = () => {
      void invoke("set_window_aspect", {
        ratio: frameHeight / DESIGN_WIDTH,
        maxHeight: window.screen.availHeight - 48,
      }).catch(() => {});
    };
    let resolution: MediaQueryList;
    const watch = () => {
      resolution?.removeEventListener("change", watch);
      resolution = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
      resolution.addEventListener("change", watch);
      measure();
    };
    watch();
    window.addEventListener("resize", measure);
    return () => {
      resolution.removeEventListener("change", watch);
      window.removeEventListener("resize", measure);
    };
  }, [frameHeight]);
  return ref;
}

/** Localized cadence in the status footer. */
export function everyText(intervalSecs: number): string {
  if (intervalSecs === 0) return tr("intervalManual");
  if (intervalSecs === 3600) return tr("everyHour");
  if (intervalSecs > 0 && intervalSecs % 60 === 0) return tr("everyMinutes", intervalSecs / 60);
  return tr("everySeconds", intervalSecs);
}

import { en, type MessageKey } from "./i18n/en";
import { ko } from "./i18n/ko";
import { zh } from "./i18n/zh";
import { ja } from "./i18n/ja";

export const messages = { en, ko, zh, ja } as const;
export type Locale = keyof typeof messages;
export type Language = "system" | Locale;
export type { MessageKey };
export const languages = ["system", "en", "ko", "zh", "ja"] as const;

export function resolveLocale(tag = globalThis.navigator?.language): Locale {
  const language = tag?.toLowerCase().split("-")[0];
  return language === "ko" || language === "ja" || language === "zh" ? language : "en";
}

// The flyout is a single document. All view models and formatters read its accepted locale.
let locale = resolveLocale();
const listeners = new Set<() => void>();
export function subscribeLocale(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
export const getLocale = () => locale;
export function applyLocale(next: Locale) {
  if (typeof document !== "undefined") document.documentElement.lang = next;
  if (locale === next) return;
  locale = next;
  for (const listener of listeners) listener();
}

export function tr(key: MessageKey, ...args: (string | number)[]): string {
  return messages[locale][key].replace(/\{(\d+)\}/g, (_, index: string) => {
    const value = args[Number(index)];
    return typeof value === "number" ? value.toLocaleString(locale) : String(value);
  });
}

/** Keep the key for a local failure while the user switches languages. */
export class FlyoutError extends Error {
  constructor(readonly key: MessageKey) {
    super(tr(key));
  }
}

export type ErrorDetail = string | FlyoutError;
export function captureError(reason: unknown): ErrorDetail {
  if (reason instanceof FlyoutError) return reason;
  return reason instanceof Error ? reason.message : String(reason);
}
export function errorText(detail: ErrorDetail): string {
  return typeof detail === "string" ? detail : tr(detail.key);
}

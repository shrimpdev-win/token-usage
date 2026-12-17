import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { tr } from "@/lib/i18n";

import { copyTextWithFallback } from "@/lib/clipboard";

const copyTargets = ".copyable, pre, [role=alert], [data-issue-id] p, .setting-copy > p, td[title]";

export function shortcutOf(e: Pick<KeyboardEvent, "key" | "ctrlKey" | "altKey" | "metaKey" | "shiftKey">) {
  if (e.altKey || e.metaKey) return null;
  const k = e.key.toLowerCase();
  if (k === "f5" || (e.ctrlKey && k === "r")) return e.shiftKey ? "block" : "refresh";
  if (["f3", "f7"].includes(k)) return "block";
  if (!e.ctrlKey) return null;
  if (["p", "f", "g", "s", "u"].includes(k)) return "block";
  if (!e.shiftKey && k === ",") return "settings";
  if (!e.shiftKey && /^[1-9]$/.test(k)) return Number(k);
  return null;
}

export function DesktopInput({ refresh }: { refresh: () => void }) {
  const [menu, setMenu] = useState<{ x: number; y: number; text: string } | null>(null);
  const [feedback, setFeedback] = useState<{ ok: boolean } | null>(null);
  useEffect(() => {
    if (!feedback) return;
    const timer = setTimeout(() => setFeedback(null), 2000);
    return () => clearTimeout(timer);
  }, [feedback]);
  const box = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!menu || !box.current) return;
    const el = box.current;
    el.showPopover();
    el.style.left = Math.max(0, Math.min(menu.x, innerWidth - el.offsetWidth)) + "px";
    el.style.top = Math.max(0, Math.min(menu.y, innerHeight - el.offsetHeight)) + "px";
    el.querySelector("button")?.focus({ preventScroll: true });
  }, [menu]);
  useEffect(() => {
    const keydown = (e: KeyboardEvent) => {
      if (menu && e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        setMenu(null);
        return;
      }
      const key = shortcutOf(e);
      if (!key) return;
      e.preventDefault();
      if (menu || document.querySelector("dialog[open]") || e.repeat) return;
      if (key === "refresh") refresh();
      else {
        const tab =
          key === "settings"
            ? document.querySelector<HTMLButtonElement>('[data-tab="settings"]')
            : typeof key === "number"
              ? document.querySelectorAll<HTMLButtonElement>("[role=tablist] [role=tab]")[key - 1]
              : null;
        tab?.click();
        tab?.focus({ preventScroll: true });
      }
    };
    const context = (e: MouseEvent) => {
      e.preventDefault();
      const el = e.target instanceof Element ? e.target.closest(copyTargets) : null;
      const text = window.getSelection()?.toString().trim() || el?.textContent?.trim();
      setMenu(text ? { x: e.clientX, y: e.clientY, text } : null);
    };
    const close = () => setMenu(null);
    const outside = (event: PointerEvent) => {
      if (!box.current?.contains(event.target as Node)) close();
    };
    window.addEventListener("keydown", keydown, true);
    window.addEventListener("contextmenu", context);
    window.addEventListener("pointerdown", outside);
    window.addEventListener("blur", close);
    window.addEventListener("resize", close);
    return () => {
      window.removeEventListener("keydown", keydown, true);
      window.removeEventListener("contextmenu", context);
      window.removeEventListener("pointerdown", outside);
      window.removeEventListener("blur", close);
      window.removeEventListener("resize", close);
    };
  }, [menu, refresh]);
  return menu ? (
    <div
      ref={box}
      popover="manual"
      className="fixed inset-auto m-0 rounded border border-border-strong bg-surface p-1 text-ink shadow-lg"
    >
      <button
        type="button"
        className="min-h-8 min-w-8 rounded px-4 py-1.5 text-xs hover:bg-surface-2"
        onClick={async () => {
          setFeedback({ ok: await copyTextWithFallback(menu.text) });
          setMenu(null);
        }}
      >
        {tr("copy")}
      </button>
    </div>
  ) : feedback ? (
    <span role="status" className="copy-feedback">
      {tr(feedback.ok ? "copiedBrief" : "copyUnavailable")}
    </span>
  ) : null;
}

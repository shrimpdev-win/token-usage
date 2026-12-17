import { applyLocale, captureError, errorText, resolveLocale, tr, type ErrorDetail } from "@/lib/i18n";
import { listen } from "@tauri-apps/api/event";
import { isTauri } from "@tauri-apps/api/core";
import { DesktopInput } from "@/components/desktop-input";
import { isRoute, type Route } from "@/lib/actions";
import { StrictMode, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { Button, Spinner } from "@/components/controls";
import { Dashboard } from "@/components/dashboard";
import { hideWindow, watchStatus } from "@/lib/desktop";
import type { StatusData } from "@/lib/types";
import "./styles.css";
import { copyTextWithFallback } from "@/lib/clipboard";

function App() {
  const [data, setData] = useState<StatusData | null>(null);
  const [error, setError] = useState<ErrorDetail | null>(null);
  const [requestedRoute, setRequestedRoute] = useState<Route | null>(null);
  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const subscription = listen<unknown>("navigate", ({ payload }) => {
      if (active && isRoute(payload)) setRequestedRoute({ ...payload });
    });
    void subscription.catch((e) => {
      if (active) setError(captureError(e));
    });
    return () => {
      active = false;
      void subscription.then((off) => off()).catch(() => {});
    };
  }, []);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    return watchStatus(
      (next) => {
        setData((prev) => (!prev || next.revision >= prev.revision ? next : prev));
        setError(null);
      },
      (reason) => setError(captureError(reason)),
    );
  }, [attempt]);
  const [copyFeedback, setCopyFeedback] = useState<{ ok: boolean } | null>(null);
  useEffect(() => {
    if (!copyFeedback) return;
    const timer = setTimeout(() => setCopyFeedback(null), 2000);
    return () => clearTimeout(timer);
  }, [copyFeedback]);
  useEffect(() => {
    if (data) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented) void hideWindow().catch(() => {});
    };
    window.addEventListener("keydown", escape);
    return () => window.removeEventListener("keydown", escape);
  }, [data]);
  if (data)
    return (
      <Dashboard
        requestedRoute={requestedRoute}
        initial={data}
        connectionError={error}
        reconnect={() => {
          setError(null);
          setAttempt((n) => n + 1);
        }}
      />
    );
  return (
    <main className="flex h-dvh overflow-y-auto flex-col items-center justify-center gap-3 bg-bg p-6 text-center text-ink">
      <DesktopInput refresh={() => setAttempt((n) => n + 1)} />
      <h1 className="text-base font-semibold">Token Usage</h1>
      <p
        role={error ? "alert" : "status"}
        className={`flex w-full max-w-[320px] items-center justify-center gap-2 text-xs ${error ? "text-critical" : "text-ink-2"}`}
      >
        {error ? null : <Spinner label={tr("checking")} />}
        <span className="min-w-0 break-words">{error ? tr("startupFailure") : tr("checkingCli")}</span>
      </p>
      {error && (
        <details className="w-full max-w-80 text-left text-xs">
          <summary className="min-h-8 cursor-pointer">{tr("technicalDetails")}</summary>
          <p className="copyable wrap-anywhere">{errorText(error)}</p>
        </details>
      )}
      <div className="flex flex-wrap justify-center gap-2">
        {error && (
          <Button onClick={async () => setCopyFeedback({ ok: await copyTextWithFallback(errorText(error)) })}>
            {tr(copyFeedback ? (copyFeedback.ok ? "copiedBrief" : "copyUnavailable") : "copyError")}
          </Button>
        )}
        {error ? (
          <Button
            variant="accent"
            onClick={() => {
              setError(null);
              setAttempt((n) => n + 1);
            }}
          >
            {tr("retry")}
          </Button>
        ) : null}
        <Button onClick={() => void hideWindow().catch(() => {})}>{tr("closeWindow")}</Button>
      </div>
    </main>
  );
}

applyLocale(resolveLocale());
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);

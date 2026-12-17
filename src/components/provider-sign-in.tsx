import { useEffect, useRef, useState } from "react";
import type { AppActions } from "@/lib/actions";
import { copyTextWithFallback } from "@/lib/clipboard";
import { tr } from "@/lib/i18n";
import type { Provider, ProviderStatus } from "@/lib/types";
import { LOGIN_HINT, lookupDisabled, type lookupFeedback } from "@/lib/view";
import { Button } from "./controls";

const signIn = {
  claude: { command: "claude", guide: "https://code.claude.com/docs/en/quickstart" },
  codex: { command: "codex login", guide: "https://developers.openai.com/codex/cli/" },
  agy: { command: "agy", guide: "https://antigravity.google/docs/cli/getting-started" },
} as const;

export function SignInActions({ provider, actions }: { provider: Provider; actions: AppActions }) {
  const [copyState, setCopyState] = useState<"copied" | "error" | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const { command, guide } = signIn[provider];
  const copy = async () => {
    clearTimeout(timer.current);
    setCopyState((await copyTextWithFallback(command)) ? "copied" : "error");
    timer.current = setTimeout(() => setCopyState(null), 2000);
  };
  return (
    <>
      <code className="copyable">{command}</code>
      <div className="flex flex-wrap items-center gap-2">
        <Button onClick={copy}>{tr("copyLoginCmd")}</Button>
        <Button
          onClick={() => actions.openLoginTerminal(provider)}
          disabled={actions.pending(`login:${provider}`)}
        >
          {tr("loginTerminal")}
        </Button>
        <a
          className="inline-flex min-h-8 items-center text-accent underline"
          href={guide}
          target="_blank"
          rel="noreferrer"
        >
          {tr("installGuide")}
        </a>
      </div>
      {copyState && (
        <small role="status">{tr(copyState === "copied" ? "loginCmdCopied" : "copyLoginFailed")}</small>
      )}
    </>
  );
}

export function LookupNotice({
  status,
  actions,
  feedback,
}: {
  status: ProviderStatus;
  actions: AppActions;
  feedback: ReturnType<typeof lookupFeedback>;
}) {
  const { login, message } = feedback;
  if (!login)
    return (
      <div className={lookupDisabled(status) ? "lookup-notice neutral" : "lookup-notice"} role="status">
        <p className="copyable">{message}</p>
      </div>
    );
  return (
    <div className="lookup-notice">
      <p role="status" className="copyable">
        {message}
      </p>
      <Button
        disabled={actions.pending("login:" + status.provider)}
        onClick={() => actions.openLoginTerminal(status.provider)}
      >
        {tr("loginTerminal")}
      </Button>
      <details className="w-full">
        <summary>{tr("loginHow")}</summary>
        <p className="copyable mt-1">{tr(LOGIN_HINT[status.provider])}</p>
      </details>
    </div>
  );
}

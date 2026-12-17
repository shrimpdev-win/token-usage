import { tr } from "@/lib/i18n";
// Command Rail shell chrome: the fixed left icon rail (전체 · each service · notifications ·
// settings, plus refresh-all) and the slim topbar above the canvas.
// WAI-ARIA tabs: one tab stop; arrow keys (both axes) / Home / End move and activate.
import { forwardRef, useEffect, useRef } from "react";
import type { Route } from "@/lib/actions";
import type { AlertThresholds } from "@/lib/alerts";
import { badgeOf, bellLabel, needsAttention, type Issue } from "@/lib/issues";
import type { DisplayMetric, ProviderStatus } from "@/lib/types";
import { missingPin, serviceStatus, stateWord } from "@/lib/view";
import { Icons } from "./controls";
import { BellIcon } from "./notifications";
import { ProviderLogo } from "./provider-logo";

/** Stable tab key of a route: "home", "provider:claude", "alerts", "settings". */
export const tabKeyOf = (r: Route): string => (r.name === "provider" ? `provider:${r.provider}` : r.name);
/** DOM id of a tab (the panel is labelled by it). */
export const tabDomId = (key: string) => `tab-${key.replace(":", "-")}`;
export const PANEL_ID = "tabpanel";

/** When a keyboard route change retains a tab node, focus must follow its selection. */
export function shouldFocusTab(keyboard: boolean, focusInTabs: boolean, focusLost: boolean) {
  return keyboard && (focusInTabs || focusLost);
}

const STEP: Record<string, number> = { ArrowUp: -1, ArrowLeft: -1, ArrowDown: 1, ArrowRight: 1 };

/** Next tab index for the vertical rail; both arrow axes move, Home / End jump. */
export function nextTabIndex(count: number, index: number, key: string): number {
  if (!count) return index;
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  const step = STEP[key];
  return step === undefined ? index : (index + step + count) % count;
}

/** Route changes reveal the selected tab. Keyboard navigation also moves focus. */
export function revealTab(
  tab: Pick<HTMLButtonElement, "focus" | "scrollIntoView"> | null | undefined,
  focus = false,
) {
  if (focus) tab?.focus();
  tab?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
}

interface Tab {
  key: string;
  route: Route;
  label: string;
  content: React.ReactNode;
  className: string;
}

export const TabBar = forwardRef<
  HTMLDivElement,
  {
    providers: ProviderStatus[];
    issues: Issue[];
    active: Route;
    onSelect: (r: Route) => void;
    now?: number;
    thresholds?: AlertThresholds;
    refreshing?: boolean;
    onRefresh?: () => void;
  }
>(function TabBar(
  { providers, issues, active, onSelect, now = Date.now(), thresholds, refreshing = false, onRefresh },
  ref,
) {
  const { critical } = badgeOf(issues);
  const attentionCount = issues.filter(needsAttention).length;
  const activeKey = tabKeyOf(active);
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);

  const services: Tab[] = providers.map((p) => {
    const disconnected = missingPin(p);
    const dim = disconnected || !p.installed;
    const dot = serviceStatus(p, now, thresholds);
    return {
      key: `provider:${p.provider}`,
      route: { name: "provider", provider: p.provider },
      label: disconnected
        ? tr("pinTab", p.label)
        : !p.installed
          ? `${p.label} (${stateWord("notInstalled")})`
          : p.label,
      content: (
        <>
          <ProviderLogo provider={p.provider} size={18} />
          {dot ? <span aria-hidden className={`rail-dot ${dot}`} /> : null}
        </>
      ),
      className: `brand-${p.provider}${dim ? " dim" : ""}`,
    };
  });
  const home: Tab = {
    key: "home",
    route: { name: "home" },
    label: tr("overview"),
    content: Icons.grid,
    className: "",
  };
  const utilities: Tab[] = [
    {
      key: "alerts",
      route: { name: "alerts" },
      label: bellLabel(issues),
      className: `util${critical ? " crit" : ""}`,
      content: (
        <>
          <BellIcon filled={critical} />
          {attentionCount > 0 ? (
            <span aria-hidden className="rail-badge tab-badge num">
              {attentionCount > 9 ? "9+" : attentionCount}
            </span>
          ) : issues.length > 0 ? (
            <span aria-hidden className="rail-info-dot tab-info-dot" />
          ) : null}
        </>
      ),
    },
    {
      key: "settings",
      route: { name: "settings" },
      label: tr("settings"),
      content: Icons.cog,
      className: "util",
    },
  ];
  const tabs = [home, ...services, ...utilities];
  const activeIndex = tabs.findIndex((tab) => tab.key === activeKey);
  useEffect(() => {
    revealTab(tabRefs.current[activeIndex]);
  }, [activeKey, activeIndex]);

  const onKey = (e: React.KeyboardEvent, index: number) => {
    const next = nextTabIndex(tabs.length, index, e.key);
    const tab = tabs[next];
    if (next === index || !tab) return;
    e.preventDefault();
    onSelect(tab.route);
    revealTab(tabRefs.current[next], true);
  };
  const button = (t: Tab) => {
    const i = tabs.indexOf(t);
    const selected = t.key === activeKey;
    return (
      <button
        key={t.key}
        ref={(el) => {
          tabRefs.current[i] = el;
        }}
        type="button"
        role="tab"
        id={tabDomId(t.key)}
        data-tab={t.key}
        aria-selected={selected}
        aria-controls={PANEL_ID}
        aria-label={t.label}
        title={t.label}
        tabIndex={selected || (i === 0 && activeIndex < 0) ? 0 : -1}
        onClick={() => onSelect(t.route)}
        onKeyDown={(e) => onKey(e, i)}
        className={`rail-btn ${t.className}`}
      >
        {t.content}
      </button>
    );
  };

  return (
    <nav className="rail">
      <div
        ref={ref}
        role="tablist"
        aria-label={tr("screens")}
        aria-orientation="vertical"
        className="rail-tabs"
      >
        <div role="none" className="rail-group rail-top">
          {button(home)}
          {services.length ? <span aria-hidden className="rail-sep" /> : null}
          {services.map(button)}
        </div>
        <div role="none" className="rail-group rail-bottom">
          <span aria-hidden className="rail-sep" />
          {utilities.map(button)}
        </div>
      </div>
      {/* Not a tab, so it follows the tablist in the DOM (and in Tab order); CSS order shows it above alerts. */}
      {onRefresh ? (
        <button
          type="button"
          className={`rail-btn util rail-refresh${refreshing ? " busy" : ""}`}
          aria-label={tr("refreshAll")}
          title={`${tr("refreshAll")} (F5)`}
          aria-busy={refreshing}
          disabled={refreshing}
          onClick={onRefresh}
        >
          <span className={refreshing ? "spin inline-flex" : "inline-flex"}>{Icons.sync}</span>
        </button>
      ) : null}
    </nav>
  );
});

/** The clock stays compact. A longer action result has room to wrap outside the title row. */
export function Topbar({
  title,
  sync,
  syncTitle,
  syncTone = "",
  result,
  status,
  metric,
  metricBusy = false,
  onMetric,
  pinned = false,
  onPin,
  onClose,
}: {
  title: string;
  sync?: string;
  syncTitle?: string;
  syncTone?: "" | "ok" | "warn";
  result?: string;
  /** Screen-reader announcement of state changes only (not the ticking clock). */
  status?: string;
  metric?: DisplayMetric;
  metricBusy?: boolean;
  onMetric?: () => void;
  pinned?: boolean;
  onPin?: () => void;
  onClose?: () => void;
}) {
  const metricName = metric === "used" ? tr("metricUsed") : tr("metricRemaining");
  return (
    <>
      <header className="topbar">
        <div className="topbar-left">
          <h1 className="topbar-title" title={title}>
            {title}
          </h1>
          {sync ? (
            <span
              className={`topbar-sync num${syncTone ? ` tone-${syncTone}` : ""}`}
              title={syncTitle ?? sync}
              aria-label={syncTitle}
            >
              {result && syncTone === "ok" && Icons.check}
              <span>{sync}</span>
            </span>
          ) : null}
          <span role="status" className="sr-only">
            {status ?? ""}
          </span>
        </div>
        <div className="topbar-right">
          {metric && onMetric ? (
            <button
              type="button"
              className="mode-chip num"
              data-metric={metric}
              aria-label={tr("metricToggle", metricName)}
              title={tr("metricToggle", metricName)}
              disabled={metricBusy}
              onClick={onMetric}
            >
              {Icons.swap}
              {tr(metric === "used" ? "metricChipUsed" : "metricChipRemaining")}
            </button>
          ) : null}
          <button
            type="button"
            className={`win-btn${pinned ? " pinned" : ""}`}
            aria-label={tr("pinWindow")}
            title={tr("pinWindow")}
            aria-pressed={pinned}
            onClick={onPin}
          >
            {Icons.pin}
          </button>
          <button
            type="button"
            className="win-btn"
            aria-label={tr("closeWindow")}
            title={tr("closeWindow")}
            onClick={onClose}
          >
            {Icons.close}
          </button>
        </div>
      </header>
      {result && syncTone !== "ok" && (
        <div aria-hidden className={`topbar-result tone-${syncTone}`}>
          {result}
        </div>
      )}
    </>
  );
}

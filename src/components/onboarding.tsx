import { useId, useState } from "react";
import { tr } from "@/lib/i18n";
import type { AppSettings, OnboardingOptions, Provider, ProviderStatus } from "@/lib/types";
import { SERVICE_NAME } from "@/lib/view";
import { Button, SettingRow, Spinner, Switch } from "./controls";
import { BrandMark } from "./provider-logo";
import { IntervalSelect } from "./interval-select";

const ORDER: Provider[] = ["claude", "codex", "agy"];

/** Services offered at first run: those the snapshot knows, in rail order. */
export function onboardingServices(providers: ProviderStatus[]): Provider[] {
  const known = ORDER.filter((id) => providers.some((p) => p.provider === id));
  return known.length ? known : ORDER;
}

/** Start with what is installed and not already hidden; never with nothing selected. */
export function initialSelection(providers: ProviderStatus[], settings: AppSettings): Provider[] {
  const services = onboardingServices(providers);
  const hidden = new Set(settings.hiddenProviders ?? []);
  const installed = services.filter(
    (id) => !hidden.has(id) && providers.find((p) => p.provider === id)?.installed,
  );
  if (installed.length) return installed;
  const shown = services.filter((id) => !hidden.has(id));
  return shown.length ? shown : services;
}

/** Unselected services are hidden; at least one stays visible. */
export function hiddenFor(services: Provider[], selected: Provider[]): Provider[] {
  return services.filter((id) => !selected.includes(id));
}

/** The first-run request: the chosen startup preferences plus every unselected service to hide. */
export function startOptions(
  choices: Omit<OnboardingOptions, "hiddenProviders">,
  services: Provider[],
  selected: Provider[],
): OnboardingOptions {
  return { ...choices, hiddenProviders: hiddenFor(services, selected) };
}

export function Onboarding({
  settings,
  providers = [],
  busy,
  error,
  onStart,
  onClose,
}: {
  settings: AppSettings;
  providers?: ProviderStatus[];
  busy: boolean;
  error: string | null;
  onStart: (options: OnboardingOptions) => void;
  onClose: () => void;
}) {
  const idBase = useId();
  const services = onboardingServices(providers);
  const [selected, setSelected] = useState<Provider[]>(() => initialSelection(providers, settings));
  const [choices, setChoices] = useState<Omit<OnboardingOptions, "hiddenProviders">>(() => ({
    notifications: settings.notifications,
    resetAlerts: settings.resetAlerts,
    accountSaving: settings.accountSaving,
    allowAgyCli: settings.allowAgyCli ?? true,
    intervalSecs: settings.intervalSecs,
  }));
  const toggles = [
    ["notifications", "popupAlerts"],
    ["resetAlerts", "resetAlerts"],
    ["accountSaving", "saveSignIns"],
    ["allowAgyCli", "allowAgyFallback"],
  ] as const;
  const toggle = (id: Provider) =>
    setSelected((prev) =>
      prev.includes(id)
        ? prev.length > 1
          ? prev.filter((p) => p !== id)
          : prev
        : ORDER.filter((p) => p === id || prev.includes(p)),
    );
  return (
    <main className="flyout overflow-y-auto bg-bg px-4 py-3 text-ink" data-onboarding>
      <div className="onboarding-wrap">
        <header className="ob-header">
          <img alt="" className="ob-logo" src="/icon.svg" width={40} height={40} />
          <h1 className="ob-title">{tr("onboardingTitle")}</h1>
          <p className="ob-sub">{tr("onboardingSubtitle")}</p>
        </header>

        <div className="ob-list" role="group" aria-label={tr("visibleServices")}>
          {services.map((id) => {
            const p = providers.find((item) => item.provider === id);
            const on = selected.includes(id);
            const last = on && selected.length <= 1;
            const meta =
              p?.account?.email ?? (p ? tr(p.installed ? "detectedInstalled" : "detectedMissing") : "");
            const metaId = `${idBase}-${id}-meta`;
            return (
              <button
                key={id}
                type="button"
                role="switch"
                aria-checked={on}
                data-service={id}
                disabled={busy}
                aria-describedby={meta || last ? metaId : undefined}
                title={last ? tr("onboardingKeepOne") : undefined}
                className="ob-row"
                onClick={() => toggle(id)}
              >
                <span className="ob-row-left">
                  <BrandMark provider={id} dim={!on} />
                  <span className="ob-row-text">
                    <span className="ob-row-name" title={p?.label ?? SERVICE_NAME[id]}>
                      {p?.label ?? SERVICE_NAME[id]}
                    </span>
                    <span id={metaId} className="ob-row-meta" title={last ? tr("onboardingKeepOne") : meta}>
                      {last ? tr("onboardingKeepOne") : meta}
                    </span>
                  </span>
                </span>
                <span aria-hidden className="ob-switch">
                  <span className="switch-track">
                    <span className="switch-thumb" />
                  </span>
                </span>
              </button>
            );
          })}
        </div>

        {error && (
          <p role="alert" className="text-xs text-critical">
            {error}
          </p>
        )}

        <div className="ob-foot">
          <Button
            variant="accent"
            className="primary-btn w-full"
            disabled={busy || !selected.length}
            onClick={() => onStart(startOptions(choices, services, selected))}
          >
            {busy && <Spinner label={tr("working")} />}
            {tr("onboardingStart", selected.length)}
          </Button>
          <p className="ob-note">
            {tr("onboardingNote")}
            <span className="mt-1 block text-xs">{tr("consentInfo")}</span>
          </p>
          <details className="card text-xs">
            <summary className="adv-summary">
              {tr("onboardingOptions")}
              <svg
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
                strokeLinecap="round"
                strokeLinejoin="round"
                aria-hidden
                className="adv-chevron"
              >
                <path d="m6 9 6 6 6-6" />
              </svg>
            </summary>
            <div className="adv-body">
              {toggles.map(([field, label]) => (
                <SettingRow key={field} htmlFor={field} label={tr(label)}>
                  <Switch
                    id={field}
                    label={tr(label)}
                    checked={choices[field]}
                    disabled={busy}
                    onChange={(v) => setChoices((prev) => ({ ...prev, [field]: v }))}
                  />
                </SettingRow>
              ))}
              <SettingRow label={tr("refreshInterval")} htmlFor="onboard-interval">
                <IntervalSelect
                  id="onboard-interval"
                  value={choices.intervalSecs}
                  disabled={busy}
                  onChange={(intervalSecs) => setChoices((prev) => ({ ...prev, intervalSecs }))}
                />
              </SettingRow>
            </div>
          </details>
          <Button variant="subtle" className="self-center" onClick={onClose}>
            {tr("closeWindow")}
          </Button>
        </div>
      </div>
    </main>
  );
}

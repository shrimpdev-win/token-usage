import { getLocale, tr } from "./i18n";
import type { Provider, ProviderStatus, SavedAccount } from "./types";

interface PreviousLogins {
  email: string;
  accounts: SavedAccount[];
}

const refreshKey = /^refresh:[0-9a-f]{16}$/;

export function isPreviousLogin(provider: Provider, account: SavedAccount) {
  return provider === "agy" && account.storageState === "ok" && refreshKey.test(account.id);
}

export function awaitingAgyIdentity(p: ProviderStatus) {
  const sourceId = p.commandSource ? p.commandSource.activeAccountId : p.activeAccountId;
  return (
    p.provider === "agy" &&
    refreshKey.test(sourceId ?? "") &&
    p.accountActions?.save === false &&
    p.accountActions.switch === false
  );
}

/** Display grouping only. Native IDs still identify each separate saved login. */
export function groupPreviousLogins(
  provider: Provider,
  accounts: SavedAccount[],
  expanded: ReadonlySet<string>,
) {
  const groups = new Map<string, PreviousLogins>();
  if (provider !== "agy") return { individual: accounts, groups: [], visibleAccounts: accounts };

  const emailCounts = new Map<string, number>();
  for (const a of accounts) {
    const email = a.email?.trim().toLowerCase();
    if (email && a.storageState === "ok") emailCounts.set(email, (emailCounts.get(email) ?? 0) + 1);
  }
  const individual: SavedAccount[] = [];
  for (const a of accounts) {
    const email = a.email?.trim().toLowerCase();
    if (!email || (emailCounts.get(email) ?? 0) < 2 || a.current || !isPreviousLogin(provider, a)) {
      individual.push(a);
      continue;
    }
    const group = groups.get(email) ?? { email, accounts: [] };
    group.accounts.push(a);
    groups.set(email, group);
  }
  const previous = [...groups.values()];
  const visibleAccounts = [
    ...individual,
    ...previous.flatMap((g) => (expanded.has(g.email) ? g.accounts : [])),
  ];
  return { individual, groups: previous, visibleAccounts };
}

export function savedTimeLabel(value: string | null) {
  const savedTime = new Intl.DateTimeFormat(getLocale(), {
    dateStyle: "medium",
    timeStyle: "medium",
    hour12: false,
  });
  const time = Date.parse(value ?? "");
  return Number.isFinite(time) ? tr("savedAt", savedTime.format(time)) : tr("savedTimeUnknown");
}

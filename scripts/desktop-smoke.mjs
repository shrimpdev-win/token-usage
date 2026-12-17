// Exercise the packaged WebView + real Rust IPC with synthetic logins, no real accounts or network usage.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { chmod, mkdir, mkdtemp, readdir, readFile, rm, unlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { createServer } from "node:net";
import { once } from "node:events";
import { randomUUID } from "node:crypto";
import { createRequire } from "node:module";
import { measureFlyout } from "./measure.mjs";

if (process.platform !== "win32" || process.argv.length !== 2)
  throw new Error("Run npm run test:desktop on Windows with no executable argument.");
const lock = createServer((socket) => socket.end());
const locked = once(lock, "listening");
lock.listen("\\\\.\\pipe\\kr.argos.tokenusage.smoketest-run");
await locked;
let root, proc, ws, shots;
const pending = new Map();
const errors = [];
let id = 0;
const rejectPending = (reason) => {
  for (const [key, settle] of [...pending]) {
    pending.delete(key);
    settle({ error: { message: reason } });
  }
};
const send = (method, params = {}, timeoutMs = 20000) =>
  new Promise((done, reject) => {
    if (ws?.readyState !== WebSocket.OPEN) {
      reject(new Error(`WebView debugger not open: ${method}`));
      return;
    }
    const key = ++id;
    const timeout = setTimeout(() => {
      pending.delete(key);
      reject(new Error(`CDP timeout: ${method}`));
    }, timeoutMs);
    pending.set(key, (result) => {
      clearTimeout(timeout);
      if (result.error) reject(new Error(result.error.message));
      else done(result.result);
    });
    try {
      ws.send(JSON.stringify({ id: key, method, params }));
    } catch (err) {
      pending.delete(key);
      clearTimeout(timeout);
      reject(err);
    }
  });
const onMessage = ({ data }) => {
  const msg = JSON.parse(data);
  if (msg.id) {
    pending.get(msg.id)?.(msg);
    pending.delete(msg.id);
  }
  if (msg.method === "Runtime.exceptionThrown") errors.push(msg.params.exceptionDetails.text);
  if (msg.method === "Log.entryAdded" && msg.params.entry.level === "error") errors.push(msg.params.entry.text);
  if (msg.method === "Page.javascriptDialogOpening") {
    errors.push("Unexpected browser dialog");
    void send("Page.handleJavaScriptDialog", { accept: false }).catch(() => {});
  }
};
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
async function until(check, label, ms = 20000) {
  const deadline = Date.now() + ms;
  do {
    const value = await check();
    if (value) return value;
    await sleep(100);
  } while (Date.now() < deadline);
  throw new Error("Timed out: " + label);
}
async function stopApp() {
  ws?.close();
  if (!proc?.pid || proc.exitCode !== null || proc.signalCode !== null) return;
  proc.stdin.end();
  try {
    await until(() => proc.exitCode !== null || proc.signalCode !== null, "smoke job exit", 5000);
  } catch {
    proc.kill();
    await until(() => proc.exitCode !== null || proc.signalCode !== null, "smoke supervisor exit");
  }
}
try {
  const targetDir = resolve(".cache/desktop-smoke-target");
  const host = spawnSync("rustc", ["-vV"], { encoding: "utf8", windowsHide: true }).stdout?.match(
    /^host: ([-\w]+)\s*$/m,
  )?.[1];
  assert.match(host ?? "", /^[-\w]+-windows-msvc$/);
  const cli = createRequire(import.meta.url).resolve("@tauri-apps/cli/tauri.js");
  const build = spawnSync(
    process.execPath,
    [
      cli,
      "build",
      "--debug",
      "--no-bundle",
      "--config",
      "src-tauri/tauri.test.conf.json",
      "--target",
      host,
      "--",
      "--locked",
    ],
    {
      stdio: "inherit",
      windowsHide: true,
      env: { ...process.env, CARGO_TARGET_DIR: targetDir },
    },
  );
  assert.equal(build.status, 0, String(build.error ?? "smoke build failed"));
  const binary = join(targetDir, host, "debug", "token-usage.exe");
  const helperBuild = spawnSync(
    "cargo",
    [
      "build",
      "--locked",
      "--manifest-path",
      "src-tauri/Cargo.toml",
      "--example",
      "smoke_job",
      "--target",
      host,
      "--target-dir",
      targetDir,
    ],
    { stdio: "inherit", windowsHide: true },
  );
  assert.equal(helperBuild.status, 0, String(helperBuild.error ?? "smoke job build failed"));
  const supervisor = join(targetDir, host, "debug", "examples", "smoke_job.exe");
  const jobTest = spawnSync(process.execPath, ["--test", "scripts/check-smoke-job.mjs"], {
    stdio: "inherit",
    windowsHide: true,
    env: { ...process.env, SMOKE_JOB_RUNNER: supervisor },
  });
  assert.equal(jobTest.status, 0, "smoke process ownership check failed");
  root = await mkdtemp(join(tmpdir(), "token-usage-smoke-"));
  shots = resolve(".cache/shots", basename(root));
  await mkdir(shots, { recursive: true });
  console.log("Smoke screenshots:", shots);
  const claude = join(root, "claude");
  const codex = join(root, "codex");
  const laterCodex = join(root, "later-codex");
  const teamCodex = join(
    root,
    "synthetic-user-with-a-long-name",
    "AppData",
    "Roaming",
    "codex-profiles",
    "engineering-work-account-2",
  );
  await mkdir(claude, { recursive: true });
  await mkdir(codex, { recursive: true });
  const jwt = (claims) => `e30.${Buffer.from(JSON.stringify(claims)).toString("base64url")}.sig`;
  await writeFile(
    join(claude, ".credentials.json"),
    JSON.stringify({ claudeAiOauth: { accessToken: "SMOKE-SECRET", subscriptionType: "max" } }),
  );
  await writeFile(
    join(claude, ".claude.json"),
    JSON.stringify({ oauthAccount: { emailAddress: "smoke@example.com", accountUuid: "smoke-uuid" } }),
  );
  await writeFile(
    join(codex, "auth.json"),
    JSON.stringify({
      tokens: {
        access_token: "SMOKE-SECRET",
        account_id: "acct",
        id_token: jwt({ email: "codex@example.com" }),
      },
    }),
  );

  // Each launch has its own DevToolsActivePort file and browser UUID.
  async function launch() {
    const profile = join(root, "webview-" + randomUUID());
    await mkdir(profile);
    let spawnError;
    proc = spawn(supervisor, [binary], {
      windowsHide: true,
      stdio: ["pipe", "ignore", "inherit"],
      env: {
        ...process.env,
        CLAUDE_HOMES: claude,
        CODEX_HOMES: [codex, laterCodex, teamCodex].join(";"),
        AGY_HOMES: join(root, "none"),
        AGY_CREDENTIAL_TARGET: "token-usage-smoke:absent",
        TOKEN_USAGE_EXPECTED_IDENTIFIER: "kr.argos.tokenusage.smoketest",
        TOKEN_USAGE_FIXTURE: "1",
        TOKEN_USAGE_VISUAL_READOUT: "0",
        LIVE_USAGE: "0",
        USAGE_DATA_DIR: join(root, "data"),
        WEBVIEW2_USER_DATA_FOLDER: profile,
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=0",
      },
    });
    proc.on("error", (error) => {
      spawnError = error;
    });
    const page = await until(
      async () => {
        if (spawnError) throw spawnError;
        if (proc.exitCode !== null) throw new Error("Smoke app exited: " + proc.exitCode);
        for (const folder of [join(profile, "EBWebView"), profile]) {
          try {
            const [port, browser] = (await readFile(join(folder, "DevToolsActivePort"), "utf8"))
              .trim()
              .split(/\r?\n/);
            if (!/^\d+$/.test(port) || !browser) continue;
            const local = "http://127.0.0.1:" + port;
            const json = async (path) =>
              (await fetch(local + path, { signal: AbortSignal.timeout(1500) })).json();
            if (new URL((await json("/json/version")).webSocketDebuggerUrl).pathname !== browser) continue;
            const target = (await json("/json/list")).find(
              (t) => t.type === "page" && /^(?:https?:\/\/tauri\.localhost|tauri:\/\/localhost)\//.test(t.url),
            );
            if (target) return target;
          } catch {
            /* The profile and target appear in stages. */
          }
        }
      },
      "owned WebView target",
      60000,
    );
    ws = new WebSocket(page.webSocketDebuggerUrl);
    const socket = ws;
    await until(() => {
      if (ws.readyState >= WebSocket.CLOSING) throw new Error("WebView debugger closed");
      return ws.readyState === WebSocket.OPEN;
    }, "WebView debugger");
    ws.onmessage = onMessage;
    ws.onclose = (event) => {
      if (ws === socket) rejectPending(`WebView debugger closed (code ${event.code})`);
    };
    ws.onerror = () => {
      if (ws === socket) rejectPending("WebView debugger error");
    };
  }
  await launch();
  const evaluate = async (expression) => {
    const out = await send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
    if (out.exceptionDetails)
      throw new Error(out.exceptionDetails.exception?.description ?? out.exceptionDetails.text);
    return out.result.value;
  };
  await send("Runtime.enable");
  await send("Log.enable");
  await send("Page.enable");
  // The target can be listed before its first navigation commits (still about:blank); reloading then leaves a blank page.
  await until(
    () => evaluate("document.readyState === 'complete' && !!window.__TAURI_INTERNALS__").catch(() => false),
    "first navigation",
  );
  // Reload after attaching to catch initial rendering, CSP, and command errors.
  await send("Page.reload", { ignoreCache: true });
  const dashboardReady = `!!window.__TAURI_INTERNALS__ && !!document.querySelector('[data-tab="provider:agy"]') && !!document.querySelector('.rail .rail-refresh')`;
  let loaded = false;
  // Debug builds are slow to produce the first snapshot.
  for (let i = 0; i < 240; i++) {
    // The flyout shows the Command Rail: one tab per service and the refresh-all button.
    loaded = await evaluate(dashboardReady);
    if (loaded) break;
    await sleep(250);
  }
  assert.ok(loaded, await evaluate("(document.body?.innerText ?? '')"));
  const pageUrl = await evaluate("location.href");
  assert.match(
    pageUrl,
    /^(?:https?:\/\/tauri\.localhost|tauri:\/\/localhost)\//,
    "UI must load from the embedded Tauri assets",
  );
  const result = await evaluate("window.__TAURI_INTERNALS__.invoke('get_status', { force: false })");
  assert.equal(result.providers.length, 3);
  assert.equal(result.providers[0].account.email, "smoke@example.com");
  assert.equal(result.settings.accountSaving, false, "saving logins is opt-in");
  assert.equal(result.providers[1].accounts.length, 0);
  assert.equal(result.providers[2].authenticated, false);
  assert.ok(!JSON.stringify(result).includes("SMOKE-SECRET"), "credentials must not reach the UI");
  const text = await evaluate("(document.body?.innerText ?? '')");
  for (const s of ["Claude", "Codex", "Antigravity"]) assert.ok(text.includes(s), s);
  // Tile -> detail page: the account and the saving opt-in live there.
  // Service rows carry a stable data-nav id (their accessible names include live values).
  const openTile = (provider) =>
    evaluate(`document.querySelector('[data-nav="provider:${provider}"]')?.click() ?? false`);
  const tab = (key) => evaluate(`document.querySelector('[data-tab="${key}"]').click()`);
  const waitFor = async (needle) => {
    for (
      let i = 0;
      i < 40 && !(await evaluate(`(document.body?.innerText ?? '').includes(${JSON.stringify(needle)})`));
      i++
    )
      await sleep(250);
    return evaluate(`(document.body?.innerText ?? '').includes(${JSON.stringify(needle)})`);
  };
  const waitUntil = async (expression, label) => {
    for (let i = 0; i < 80; i++) {
      if (await evaluate(`Boolean(${expression})`)) return;
      await sleep(100);
    }
    assert.fail(label);
  };
  const clickText = async (text, selector = "button") => {
    assert.ok(
      await evaluate(
        `(() => { const el = [...document.querySelectorAll(${JSON.stringify(selector)})].find(e => e.textContent.trim() === ${JSON.stringify(text)}); if (!el || el.disabled) return false; el.focus(); el.click(); return true; })()`,
      ),
      `enabled button: ${text}`,
    );
  };
  const key = async (key, shift = false) => {
    const virtual = {
      Tab: 9,
      Enter: 13,
      Escape: 27,
      ArrowLeft: 37,
      ArrowUp: 38,
      ArrowRight: 39,
      Home: 36,
      End: 35,
    }[key];
    const params = { key, code: key, windowsVirtualKeyCode: virtual, modifiers: shift ? 8 : 0 };
    await send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...params });
    if (key === "Enter") {
      await send("Input.dispatchKeyEvent", { type: "char", ...params, text: "\r", unmodifiedText: "\r" });
    }
    await send("Input.dispatchKeyEvent", { type: "keyUp", ...params });
  };
  const snapshot = () => evaluate("window.__TAURI_INTERNALS__.invoke('get_status', { force: false })");
  // Deliver the resume broadcast only to this isolated fixture's visible top-level window.
  const previousAttempt = await until(
    async () => (await snapshot()).providers[1].lastAttemptAt,
    "startup quota request",
  );
  const resumeCommand = `
    $ErrorActionPreference = 'Stop'
    $app = @(Get-Process -Name token-usage | Where-Object { $_.Path -eq $env:SMOKE_BINARY })
    if ($app.Count -ne 1 -or $app[0].MainWindowHandle -eq 0) { throw 'Missing smoke window' }
    Add-Type -Name PowerEvent -Namespace Smoke -MemberDefinition '[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, UIntPtr wp, IntPtr lp);'
    if (-not [Smoke.PowerEvent]::PostMessage($app[0].MainWindowHandle, 0x218, [UIntPtr]::new([uint32]18), [IntPtr]::Zero)) { throw 'Resume message failed' }
  `;
  const resume = spawnSync(
    "powershell.exe",
    [
      "-NoProfile",
      "-NonInteractive",
      "-EncodedCommand",
      Buffer.from(resumeCommand, "utf16le").toString("base64"),
    ],
    { env: { ...process.env, SMOKE_BINARY: binary }, windowsHide: true, encoding: "utf8", timeout: 15000 },
  );
  assert.equal(resume.status, 0, resume.stderr);
  await until(
    async () => (await snapshot()).providers[1].lastAttemptAt !== previousAttempt,
    "resume quota request",
  );
  const refreshAll = "document.querySelector('.rail .rail-refresh[aria-busy=\"false\"]:enabled')";
  await waitUntil(refreshAll, "manual refresh available after resume");
  const resumedAt = (await snapshot()).providers[1].lastAttemptAt;
  // This fixture denies live calls. Never show a success checkmark or obscure
  // the first card when every eligible provider is disabled.
  await evaluate(`(() => {
    const observer = new MutationObserver(() => {
      const banner = document.querySelector('.topbar-result');
      const canvas = document.querySelector('.canvas');
      if (!banner || !canvas) return;
      window.__smokeRefreshFeedback = {
        warning: banner.classList.contains('tone-warn') && Boolean(banner.textContent.trim()),
        clear: banner.getBoundingClientRect().bottom <= canvas.getBoundingClientRect().top + 0.5,
      };
      observer.disconnect();
    });
    observer.observe(document.querySelector('.main-pane'), {childList: true, subtree: true});
  })()`);
  await evaluate(refreshAll + ".click()");
  await until(async () => (await snapshot()).providers[1].lastAttemptAt !== resumedAt, "manual quota request");
  await waitUntil("window.__smokeRefreshFeedback", "skipped refresh feedback");
  assert.deepEqual(await evaluate("window.__smokeRefreshFeedback"), { warning: true, clear: true });
  // The vertical Command Rail holds every tab plus refresh-all without scrolling at normal heights.
  const allTabsFit = `(() => {
    const rail = document.querySelector('.rail');
    if (!rail || rail.scrollWidth > rail.clientWidth || rail.scrollHeight > rail.clientHeight || rail.scrollLeft || rail.scrollTop) return false;
    const bounds = rail.getBoundingClientRect();
    const inside = (el, area) => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && r.left >= area.left && r.top >= area.top && r.right <= area.right && r.bottom <= area.bottom;
    };
    const tabs = [...rail.querySelectorAll('[role="tab"]')];
    const refresh = rail.querySelector('.rail-refresh');
    return tabs.length === 6 && !!refresh && inside(refresh, bounds) && bounds.left >= 0 && bounds.right <= innerWidth && tabs.every(tab => {
      const r = tab.getBoundingClientRect();
      return inside(tab, bounds) && tab.ariaLabel && tab.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
        && [...tab.querySelectorAll('.rail-dot, .rail-badge, .rail-info-dot')].every(el => inside(el, r));
    });
  })()`;
  await evaluate("document.querySelector('[data-tab=settings]').click()");
  assert.equal(result.settings.language, "system");
  const labels = {
    en: ["Overview", "Language"],
    ko: ["전체", "언어"],
    zh: ["总览", "语言"],
    ja: ["一覧", "言語"],
  };
  const recommended = {
    en: "30 minutes (recommended)",
    ko: "30분 (권장)",
    zh: "30 分钟（推荐）",
    ja: "30分（推奨）",
  };
  const selectLanguage = async (language) => {
    const locale = language === "system" ? result.locale : language;
    const control = "document.querySelector('#settings-language')";
    await evaluate(
      `(() => { const el = ${control}; el.value = ${JSON.stringify(language)}; el.dispatchEvent(new Event('change', { bubbles: true })); })()`,
    );
    await waitUntil(
      `document.documentElement.lang === ${JSON.stringify(locale)} && ${control}.value === ${JSON.stringify(language)}`,
      "language applied",
    );
  };
  for (const language of ["en", "zh", "ja", "system", "ko"]) {
    const locale = language === "system" ? result.locale : language;
    await selectLanguage(language);
    assert.equal(
      await evaluate("document.querySelector('#settings-interval').selectedOptions[0].text"),
      recommended[locale],
    );
    const [overview, heading] = labels[locale];
    assert.equal(await evaluate("document.querySelector('[data-tab=home]').ariaLabel"), overview);
    assert.ok(await waitFor(heading));
    assert.ok(await evaluate(allTabsFit), `localized tabs fit: ${language}`);
  }
  await evaluate("document.querySelector('[data-tab=home]').click()");
  const home = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  await writeFile(join(shots, "tauri-home.png"), Buffer.from(home.data, "base64"));
  // The same home in both system themes (the app follows the system theme by default).
  for (const scheme of ["dark", "light"]) {
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: scheme }] });
    await waitUntil(`matchMedia('(prefers-color-scheme: ${scheme})').matches`, `${scheme} scheme emulated`);
    await evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))");
    const themed = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
    await writeFile(join(shots, `tauri-home-${scheme}.png`), Buffer.from(themed.data, "base64"));
  }
  await send("Emulation.setEmulatedMedia", { features: [] });
  // Fixed flyout frame: switching tabs must never resize the window.
  const frame = () => evaluate("`${window.innerWidth}x${window.innerHeight}`");
  const homeFrame = await frame();
  await evaluate("document.querySelector('[data-tab=home]').focus()");
  await key("ArrowRight");
  await key("Escape");
  await waitUntil("document.activeElement?.dataset.tab === 'home'", "Escape focuses the selected home tab");
  await key("End");
  await waitUntil("document.activeElement?.dataset.tab === 'settings'", "End selects settings");
  await key("Home");
  await waitUntil("document.activeElement?.dataset.tab === 'home'", "Home selects the first tab");
  await evaluate("document.querySelector('[data-tab=\"alerts\"]')?.click()");
  await waitUntil(
    "document.querySelector('[data-tab=alerts]')?.getAttribute('aria-selected') === 'true'",
    "alerts selected",
  );
  const alertsShot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  await writeFile(join(shots, "tauri-alerts.png"), Buffer.from(alertsShot.data, "base64"));
  assert.equal(await frame(), homeFrame, "alerts tab keeps the window size");
  await evaluate("document.querySelector('[data-tab=\"home\"]')?.click()");
  await waitUntil("!!document.querySelector('[data-nav]')", "home selected");
  await openTile("claude");
  assert.ok(await waitFor("smoke@example.com"), "claude detail page");
  assert.ok(await waitFor("로그인 저장 켜기"), "saving opt-in offered");
  await evaluate("document.querySelector('[data-tab=\"home\"]').click()");
  await openTile("codex");
  assert.ok(await waitFor("codex@example.com"), "codex detail page");
  // Opt in: the current logins are saved, sealed on disk.
  await clickText("모든 서비스의 로그인 저장 켜기");
  assert.ok(await waitFor("사용 중"));
  await waitUntil("document.querySelector('[data-account-action=alias]') != null", "saved account list");
  assert.equal(await frame(), homeFrame, "service tab keeps the window size");
  const providerShot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  await writeFile(join(shots, "tauri-provider.png"), Buffer.from(providerShot.data, "base64"));
  const saved = await snapshot();
  assert.equal(saved.settings.accountSaving, true);
  assert.equal(saved.providers[1].accounts.length, 1);
  for (const command of ["switch_account", "remove_account"]) {
    const rejection = await evaluate(
      `window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)}, { provider: "codex", id: "missing-fixture-id" }).then(() => "", String)`,
    );
    assert.match(rejection, /expected/i, "account mutation requires its confirmed source");
  }
  assert.ok(await waitFor("사용 중"), "current account marked");
  const stored = await readdir(join(root, "data", "accounts", "codex"));
  assert.equal(stored.length, 1);
  assert.ok(
    !(await readFile(join(root, "data", "accounts", "codex", stored[0]), "utf8")).includes("SMOKE-SECRET"),
    "saved logins must be sealed",
  );
  // Add a second synthetic CLI login, then exercise keyboard selection + confirmation.
  await writeFile(
    join(codex, "auth.json"),
    JSON.stringify({
      tokens: {
        access_token: "SMOKE-SECOND",
        account_id: "acct-b",
        id_token: jwt({ email: "second@example.com" }),
      },
    }),
  );
  await until(async () => (await snapshot()).providers[1].accounts.length === 2, "second login settled");
  await waitUntil(
    "document.querySelectorAll('[data-account-action=alias]').length === 2",
    "two accounts captured",
  );
  const switchTarget =
    "Array.from(document.querySelectorAll('[data-account-action=switch]')).find(el => el.closest('[role=listitem]').textContent.includes('codex@example.com'))";
  await evaluate(switchTarget + ".focus()");
  await key("Enter");
  await waitUntil("document.querySelector('[role=dialog]')?.contains(document.activeElement)", "dialog focus");
  await send("Emulation.setDeviceMetricsOverride", {
    width: 250,
    height: 230,
    deviceScaleFactor: 2,
    mobile: false,
  });
  await evaluate(`(() => {
    const body = document.querySelector('dialog [data-account-comparison] dl');
    for (let i = 0; i < 20; i++) {
      const row = document.createElement('dt');
      row.dataset.smokeRow = '1';
      row.textContent = '긴 한도 이름 ' + i;
      body.append(row);
    }
  })()`);
  await waitUntil(
    `(() => {
    const d = document.querySelector('dialog'), scroller = d.firstElementChild;
    return scroller.scrollHeight > scroller.clientHeight && [...d.querySelectorAll('button')].every(b => {
      const r = b.getBoundingClientRect();
      return r.height > 0 && r.top >= 0 && r.bottom <= innerHeight && r.left >= 0 && r.right <= innerWidth;
    });
  })()`,
    "both dialog actions visible under a long comparison",
  );
  await evaluate("document.querySelectorAll('[data-smoke-row]').forEach(row => row.remove())");
  await send("Emulation.clearDeviceMetricsOverride");
  assert.equal(await evaluate("document.activeElement.textContent.trim()"), "취소");
  await key("Tab", true);
  assert.equal(await evaluate("document.activeElement.textContent.trim()"), "전환");
  assert.ok(
    await evaluate("document.activeElement.getBoundingClientRect().bottom <= innerHeight"),
    "dialog action visible",
  );
  await key("Escape");
  await waitUntil("!document.querySelector('[role=dialog]')", "Escape closes confirmation");
  assert.ok(
    (await readFile(join(codex, "auth.json"), "utf8")).includes("SMOKE-SECOND"),
    "cancel never switches",
  );
  assert.ok(await evaluate("document.activeElement === " + switchTarget), "focus returns to opener");
  await evaluate(switchTarget + ".click()");
  await clickText("전환", "[role=dialog] button");
  await waitUntil("!document.querySelector('[role=dialog]')", "switch succeeds through UI");
  assert.ok(
    await waitFor("계정 전환 완료 · 한도 확인 실패"),
    "successful local switch stays distinct from disabled live quota",
  );
  assert.ok((await readFile(join(codex, "auth.json"), "utf8")).includes("SMOKE-SECRET"));
  // Logged out: the saved account stays listed and can be restored from the app.
  await unlink(join(codex, "auth.json"));
  const out = await evaluate("window.__TAURI_INTERNALS__.invoke('get_status', { force: false })");
  const cx = out.providers.find((p) => p.provider === "codex");
  assert.equal(cx.authState, "missing");
  assert.equal(cx.accounts.length, 2);
  // The provider page keeps the restore verb in its action bar; the problem itself goes to the bell.
  assert.ok(await waitFor("복원"), "restore button shown after logout");
  await tab("alerts");
  await waitUntil(
    `(() => {
    const issue = document.querySelector('[data-issue-id="state:codex:auth"]');
    const group = issue?.closest('section');
    if (!group || !issue.innerText.includes('Codex 로그인 필요') || !issue.innerText.includes('복원')) return false;
    const count = group.querySelectorAll('[data-issue-id]').length;
    const info = document.querySelectorAll('[data-issue-id]').length - count;
    return count > 0 && group.ariaLabel === '주의 필요 ' + count + '건'
      && document.querySelector('[data-tab=alerts]').ariaLabel === '주의 필요 ' + count + '건 (정보 ' + info + '건)';
  })()`,
    "Codex logout is counted in the attention group and the bell",
  );
  await tab("provider:codex");
  await waitUntil(`Boolean(${switchTarget})`, "Codex restore action after checking the warning");
  await evaluate(switchTarget + ".click()");
  await clickText("복원", "[role=dialog] button");
  await waitUntil("!document.querySelector('[role=dialog]')", "restore succeeds through UI");
  assert.ok((await readFile(join(codex, "auth.json"), "utf8")).includes("SMOKE-SECRET"), "login restored");
  // Delete confirmation: cancellation leaves data, acceptance removes only the selected backup.
  const openDelete = () => evaluate("document.querySelector('[data-account-action=remove]').click()");
  const openDisable = () => evaluate("document.querySelector('#account-saving').click()");
  for (const height of [320, 560]) {
    await send("Emulation.setDeviceMetricsOverride", {
      width: 400,
      height,
      deviceScaleFactor: 1,
      mobile: false,
    });
    for (const language of ["en", "zh", "ja", "ko"]) {
      await tab("settings");
      await selectLanguage(language);
      for (const action of ["remove", "disable"]) {
        await tab(action === "remove" ? "provider:codex" : "settings");
        if (action === "remove") await openDelete();
        else await openDisable();
        await waitUntil(
          "document.querySelector('dialog[open] button:last-child') === document.activeElement",
          "cancel receives focus",
        );
        await sleep(180);
        const layout = await evaluate(`(${measureFlyout.toString()})()`);
        assert.deepEqual(layout.screen, [400, height]);
        assert.deepEqual(layout.failures, [], "confirmation layout");
        const shot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
        const png = Buffer.from(shot.data, "base64");
        assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [400, height]);
        await writeFile(join(shots, `400x${height}-${language}-${action}.png`), png);
        await evaluate("document.querySelector('dialog button:last-child').click()");
      }
    }
  }
  await tab("provider:codex");
  assert.equal((await snapshot()).providers[1].accounts.length, 2);
  await openDelete();
  await clickText("삭제", "dialog button");
  await waitUntil(
    "document.querySelectorAll('[data-account-action=alias]').length === 1",
    "selected saved account removed",
  );
  // A configured folder installed after startup is discovered without restarting.
  await mkdir(laterCodex);
  await mkdir(teamCodex, { recursive: true });
  const keepAuth = await readFile(join(codex, "auth.json"), "utf8");
  await writeFile(join(laterCodex, "auth.json"), keepAuth);
  const discovered = await snapshot();
  assert.equal(discovered.providers[1].homes.length, 3);
  // Pin through the actual provider control; the other folder remains untouched.
  // The folder control lives in the collapsed Advanced section; open it as a user would.
  await waitUntil(
    "!!document.querySelector('details.adv-details #cli-home-codex')",
    "advanced section holds the folder control",
  );
  await evaluate(
    "(() => { const d = document.querySelector('details.adv-details'); if (!d.open) d.querySelector('summary').click(); })()",
  );
  const homeSelector = "document.querySelector('details[open] #cli-home-codex')";
  await waitUntil(
    `${homeSelector}?.options.length === 4`,
    "open folder details contain auto plus three Codex folders",
  );
  await evaluate(`${homeSelector}.scrollIntoView({block:'center'})`);
  assert.ok(
    await evaluate(`(() => {
    const select = ${homeSelector};
    const label = select.labels[0];
    const details = select.closest('details[open]');
    if (!label || !details.contains(label) || !label.innerText.trim()) return false;
    const area = details.getBoundingClientRect();
    const rects = [label, select].map(el => el.getBoundingClientRect());
    return rects[0].bottom <= rects[1].top && [label, select].every((el, i) => {
      const r = rects[i];
      return r.width > 0 && r.height > 0 && r.left >= area.left && r.right <= area.right
        && r.top >= area.top && r.bottom <= area.bottom && el.contains(document.elementFromPoint(r.x + r.width/2, r.y + r.height/2));
    });
  })()`),
    "folder label and selector are visible in the open details",
  );
  const layout = await evaluate(`(${measureFlyout.toString()})()`);
  assert.deepEqual(layout.failures, [], "multi-home layout in packaged WebView");
  const chosen = discovered.providers[1].homes.find((h) => h.path === laterCodex);
  assert.ok(chosen, "newly discovered Codex folder is selectable");
  await evaluate(
    `(() => { const el = ${homeSelector}; el.value = ${JSON.stringify(chosen.id)}; el.dispatchEvent(new Event('change', { bubbles: true })); })()`,
  );
  await until(
    async () =>
      (await snapshot()).providers[1].homes.some(
        (h) => h.pinned && h.id === chosen.id && h.path === laterCodex,
      ),
    "backend switched to the selected Codex folder",
  );
  await waitUntil(
    `${homeSelector}?.value === ${JSON.stringify(chosen.id)} && !${homeSelector}.disabled`,
    "folder selection is saved and visible",
  );
  assert.equal(await readFile(join(codex, "auth.json"), "utf8"), keepAuth);
  assert.equal(await readFile(join(laterCodex, "auth.json"), "utf8"), keepAuth);
  // A settings write failure keeps memory and disk coherent and is visible on the control.
  await evaluate("document.querySelector('[data-tab=\"home\"]').click()");
  await waitUntil("!!document.querySelector('[data-nav]')", "home selected");
  await evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))");
  const listFrame = await frame(); // the list may have changed height since the first visit
  await evaluate("document.querySelector('[data-tab=settings]').click()");
  assert.ok(await waitFor("갱신 주기"));
  assert.equal(await frame(), listFrame, "settings tab keeps the window size");
  await writeFile(
    join(shots, "tauri-settings.png"),
    Buffer.from(
      (await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false })).data,
      "base64",
    ),
  );
  const settingsPath = join(root, "data", "settings.json");
  // The readout mode is a segmented radio group: pick an option, then read the checked one back.
  assert.equal(await evaluate("document.querySelector('#readout-mode').getAttribute('role')"), "radiogroup");
  assert.deepEqual(
    await evaluate("Array.from(document.querySelectorAll('#readout-mode [role=radio]'), o => o.dataset.value)"),
    ["overlay", "taskbar", "off"],
  );
  for (const mode of ["off", "taskbar", "overlay"]) {
    await evaluate(`document.querySelector('#readout-mode [data-value="${mode}"]').click()`);
    await waitUntil(
      `document.querySelector('#readout-mode [aria-checked=true]')?.dataset.value === '${mode}' && !document.querySelector('#readout-mode [data-value="${mode}"]').disabled`,
      "readout control saved",
    );
    const current = await snapshot();
    assert.equal(current.settings.readoutMode, mode);
    assert.equal(current.widget.surface, "none", "normal fixture has no native readout");
    assert.equal(
      await evaluate("document.querySelector('#readout-status').textContent"),
      current.widget.message,
    );
    assert.ok(
      await evaluate(
        "document.querySelector('#readout-status').getBoundingClientRect().top >= document.querySelector('#readout-mode').getBoundingClientRect().bottom",
      ),
      "readout status fits below the mode selector",
    );
    assert.equal(JSON.parse(await readFile(settingsPath, "utf8")).readoutMode, mode);
  }
  assert.equal(
    await evaluate(
      "window.__TAURI_INTERNALS__.invoke('set_readout_mode',{mode:'invalid'}).then(() => false, () => true)",
    ),
    true,
  );
  assert.equal((await snapshot()).settings.intervalSecs, 1800);
  assert.deepEqual(
    await evaluate(
      "Array.from(document.querySelector('#settings-interval').options, o => Number(o.value)).sort((a, b) => a - b)",
    ),
    [0, 60, 120, 300, 900, 1800, 3600],
  );
  for (const secs of [30, 77, 121]) {
    assert.ok(
      await evaluate(
        `window.__TAURI_INTERNALS__.invoke('set_interval',{secs:${secs}}).then(() => false, () => true)`,
      ),
    );
  }
  await chmod(settingsPath, 0o444);
  try {
    await evaluate(
      "document.querySelector('#settings-interval').value = '300'; document.querySelector('#settings-interval').dispatchEvent(new Event('change', { bubbles: true }))",
    );
    assert.ok(await waitFor("적용하지 못했습니다"), "settings failure shown inline");
    assert.equal((await snapshot()).settings.intervalSecs, 1800);
    await evaluate("document.querySelector('[data-tab=alerts]').click()");
    await waitUntil(
      "!!document.querySelector('[data-issue-id=\"command:interval\"] button')",
      "failed setting appears in notification center",
    );
    await clickText("설정 열기", '[data-issue-id="command:interval"] button');
    await waitUntil(
      "document.querySelector('[data-tab=settings]').getAttribute('aria-selected') === 'true'",
      "notification opens the failed control's settings",
    );
  } finally {
    await chmod(settingsPath, 0o666);
  }
  for (const secs of [0, 60, 120, 300, 3600, 1800, 900]) {
    await evaluate(
      `document.querySelector('#settings-interval').value = '${secs}'; document.querySelector('#settings-interval').dispatchEvent(new Event('change', { bubbles: true }))`,
    );
    await waitUntil(
      `document.querySelector('#settings-interval').value === '${secs}' && !document.querySelector('#settings-interval').disabled`,
      "interval saved",
    );
    assert.equal((await snapshot()).settings.intervalSecs, secs);
  }
  // OFF through its confirmation, then restart the same isolated app/data directory.
  await evaluate("document.querySelector('button[role=switch][aria-label=\"로그인 정보 저장\"]').click()");
  await clickText("저장 끄기", "dialog button");
  await waitUntil(
    "document.querySelector('button[role=switch][aria-label=\"로그인 정보 저장\"]')?.getAttribute('aria-checked') === 'false'",
    "saving OFF",
  );
  assert.equal((await snapshot()).settings.accountSaving, false);
  assert.equal(
    (
      await readdir(join(root, "data", "accounts")).catch((e) => {
        if (e.code === "ENOENT") return [];
        throw e;
      })
    ).length,
    0,
  );
  // The selected tab is visible inside the (possibly scrolled) rail; pin and close stay in the topbar right of it.
  const activeTabVisible = `(() => {
    const rail = document.querySelector('.rail');
    const active = rail?.querySelector('[role=tab][aria-selected=true]');
    const header = document.querySelector('header.topbar');
    const pin = header?.querySelector('button[aria-pressed]');
    const close = header?.querySelector('button[aria-label="닫기"]');
    if (!rail) return false;
    const bounds = rail.getBoundingClientRect();
    return [active, pin, close].every(el => {
      if (!el || el.disabled || !el.ariaLabel) return false;
      const r = el.getBoundingClientRect();
      const area = el === active ? bounds : { left: bounds.right, right: innerWidth, top: 0, bottom: innerHeight };
      return r.width > 0 && r.height > 0 && r.top >= area.top - 0.5 && r.bottom <= area.bottom + 0.5
        && r.left >= area.left - 0.5 && r.right <= area.right + 0.5
        && el.contains(document.elementFromPoint(r.x + r.width/2, r.y + r.height/2));
    });
  })()`;
  // CSS viewport size and device density vary independently in the WebView.
  for (const [width, scale] of [
    [400, 1],
    [335, 1],
    [320, 1.25],
    [250, 1.5],
    [380, 1],
    [380, 2],
  ]) {
    await send("Emulation.setDeviceMetricsOverride", {
      width,
      height: 900,
      deviceScaleFactor: scale,
      mobile: false,
    });
    await waitUntil(`innerWidth === ${width} && devicePixelRatio === ${scale}`, "emulated viewport");
    if (width === 400) assert.ok(await evaluate(allTabsFit), "all six tabs fit at 400px");
    else {
      await evaluate(
        "document.querySelector('[role=tab][aria-selected=true]').scrollIntoView({inline:'nearest',block:'nearest'})",
      );
      await waitUntil(activeTabVisible, `selected tab and window buttons visible at ${width}px, DPR ${scale}`);
    }
    assert.ok(
      await evaluate("document.documentElement.scrollWidth <= document.documentElement.clientWidth"),
      "no page-wide horizontal overflow",
    );
    if (width === 380) {
      const image = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
      await writeFile(join(shots, `settings-380-dpr${scale}.png`), Buffer.from(image.data, "base64"));
    }
  }
  const focusedTab = (name) =>
    `document.activeElement?.dataset.tab === ${JSON.stringify(name)} && document.activeElement.ariaSelected === "true"`;
  await evaluate("document.querySelector('[data-tab=settings]').focus()");
  await waitUntil(focusedTab("settings"), "settings tab focused before narrowing");
  await send("Emulation.setDeviceMetricsOverride", {
    width: 190,
    height: 260,
    deviceScaleFactor: 2,
    mobile: false,
  });
  await waitUntil(
    `innerWidth === 190 && (() => {
    const close = document.querySelector('header.topbar button[aria-label="닫기"]')?.getBoundingClientRect();
    return !!close && close.bottom <= innerHeight + 1 && close.right <= innerWidth + 1;
  })()`,
    "zoomed viewport keeps the window buttons visible",
  );
  // 260px is shorter than the rail's content: it scrolls vertically instead of overlapping its buttons.
  const rail = "document.querySelector('.rail')";
  assert.ok(
    await evaluate(`${rail}.scrollHeight > ${rail}.clientHeight && ${rail}.scrollWidth <= ${rail}.clientWidth`),
    "190x260 viewport exercises vertical rail scrolling",
  );
  assert.ok(
    await evaluate(`(() => {
    const boxes = [...${rail}.querySelectorAll('.rail-btn')].map(el => el.getBoundingClientRect());
    return boxes.every((a, i) => boxes.every((b, j) => i === j || a.bottom <= b.top + 0.5 || b.bottom <= a.top + 0.5));
  })()`),
    "rail buttons never overlap in a short window",
  );
  const narrowTabs = await evaluate(`[...${rail}.querySelectorAll('[role=tab]')].map(el => el.dataset.tab)`);
  assert.equal(narrowTabs.length, 6);
  for (const [input, selected] of [
    ...narrowTabs.map((name, i) => [i ? "ArrowRight" : "Home", name]),
    ["ArrowLeft", "alerts"],
    ["End", "settings"],
  ]) {
    await key(input);
    await waitUntil(focusedTab(selected), `${input} selects and focuses ${selected}`);
    await waitUntil(activeTabVisible, `${selected} scrolls into view and both window buttons remain reachable`);
  }
  // Tab order: selected tab -> refresh-all (after the tablist) -> topbar pin -> close.
  await key("Tab");
  await waitUntil("document.activeElement.matches('.rail .rail-refresh')", "keyboard reaches refresh-all");
  await key("Tab");
  await waitUntil("document.activeElement.matches('header button[aria-pressed]')", "keyboard reaches pin");
  await key("Tab");
  await waitUntil(
    "document.activeElement.matches('header button[aria-label=\"닫기\"]')",
    "keyboard reaches close",
  );
  await send("Emulation.setDeviceMetricsOverride", {
    width: 380,
    height: 900,
    deviceScaleFactor: 1,
    mobile: false,
  });
  await send("Emulation.setEmulatedMedia", { features: [{ name: "forced-colors", value: "active" }] });
  await waitUntil("matchMedia('(forced-colors: active)').matches", "forced colors active");
  assert.ok(await evaluate(activeTabVisible), "active tab and window buttons remain visible in high contrast");
  assert.ok(
    await evaluate(String.raw`(() => {
    const switches = Array.from(document.querySelectorAll('[role=switch]'));
    const luminance = el => {
      const color = getComputedStyle(el).backgroundColor;
      const rgb = color.match(/^rgb\((\d+), (\d+), (\d+)\)$/);
      if (!rgb || !el.checkVisibility({opacityProperty:true,visibilityProperty:true})) return NaN;
      const linear = rgb.slice(1).map(channel => {
        const v = Number(channel) / 255;
        return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
      });
      return linear[0] * 0.2126 + linear[1] * 0.7152 + linear[2] * 0.0722;
    };
    return ['true', 'false'].every(state => switches.some(el => el.ariaChecked === state)) && switches.every(el => {
      const track = el.querySelector('.switch-track');
      const thumbEl = track?.querySelector('.switch-thumb');
      if (!thumbEl) return false;
      const a = luminance(track), b = luminance(thumbEl);
      const contrast = (Math.max(a,b) + 0.05) / (Math.min(a,b) + 0.05);
      const trackRect = track.getBoundingClientRect();
      const thumbRect = thumbEl.getBoundingClientRect();
      return contrast >= 3 && thumbRect.width > 0 && thumbRect.height > 0
        && thumbRect.left >= trackRect.left && thumbRect.right <= trackRect.right
        && thumbRect.top >= trackRect.top && thumbRect.bottom <= trackRect.bottom;
    });
  })()`),
    "high contrast keeps ON and OFF switch thumbs visible and inside their track",
  );
  assert.ok(
    await evaluate(`(() => {
    const logos = Array.from(document.querySelectorAll('.brand-logo'));
    const page = getComputedStyle(document.body).backgroundColor;
    return logos.length > 0 && logos.every(el => getComputedStyle(el).backgroundColor !== page);
  })()`),
    "high contrast keeps masked provider logos visible",
  );
  const highContrast = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  await writeFile(join(shots, "settings-forced-colors.png"), Buffer.from(highContrast.data, "base64"));
  assert.deepEqual(errors, []);
  const shot = await send("Page.captureScreenshot", { format: "png", captureBeyondViewport: false });
  await writeFile(join(shots, "tauri-desktop.png"), Buffer.from(shot.data, "base64"));
  await stopApp();
  await launch();
  await send("Runtime.enable");
  await send("Log.enable");
  await waitUntil(dashboardReady, "restart loaded");
  const restarted = await snapshot();
  assert.equal(restarted.settings.readoutMode, "overlay");
  assert.equal(restarted.widget.surface, "none");
  assert.equal(restarted.settings.accountSaving, false);
  assert.equal(restarted.settings.intervalSecs, 900);
  assert.equal(restarted.providers[1].accounts.length, 0, "OFF does not recreate logins on restart");
  assert.deepEqual(errors, []);
  // Keep the supervisor's stdin open. Only the app's own tray quit path may finish this launch.
  await evaluate("void window.__TAURI_INTERNALS__.invoke('smoke_tray_quit'); true");
  const marker = (name) => join(root, "data", name);
  await until(async () => {
    try {
      await readFile(marker("quit-started"));
      return true;
    } catch (e) {
      if (e.code === "ENOENT") return false;
      throw e;
    }
  }, "tray quit started with local work in flight");
  const closing = await evaluate(
    "window.__TAURI_INTERNALS__.invoke('get_status', { force: false }).then(() => '', String)",
  );
  assert.match(closing, /종료하는 중/);
  await writeFile(marker("finish-work"), "");
  await until(() => proc.exitCode !== null || proc.signalCode !== null, "app exited through tray quit");
  assert.equal(proc.exitCode, 0);
  assert.equal(await readFile(marker("work-finished"), "utf8"), "done");
  console.log(
    JSON.stringify(
      {
        ok: true,
        providers: result.providers.length,
        sealed: true,
        switched: true,
        restored: true,
        deleted: true,
        settingsFailure: true,
        restartedSavingOff: true,
        consoleErrors: errors.length,
        origin: new URL(pageUrl).origin,
        screenshot: join(shots, "tauri-desktop.png"),
      },
      null,
      2,
    ),
  );
} catch (err) {
  if (shots && ws?.readyState === WebSocket.OPEN) {
    try {
      const failureShot = await send(
        "Page.captureScreenshot",
        { format: "png", captureBeyondViewport: false },
        5000,
      );
      await writeFile(join(shots, "failure.png"), Buffer.from(failureShot.data, "base64"));
    } catch {
      /* Best-effort diagnostic screenshot. */
    }
  }
  throw err;
} finally {
  try {
    try {
      await stopApp();
    } finally {
      if (
        root &&
        dirname(resolve(root)) === resolve(tmpdir()) &&
        basename(root).startsWith("token-usage-smoke-")
      ) {
        await rm(root, { recursive: true, force: true, maxRetries: 8, retryDelay: 250 });
      }
    }
  } finally {
    lock.close();
  }
}
